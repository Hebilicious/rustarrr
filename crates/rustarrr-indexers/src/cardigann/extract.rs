use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use quick_xml::events::Event;
use quick_xml::{Reader, XmlVersion};
use rustarrr_domain::{ExtensionError, IndexerRelease};
use scraper::{ElementRef, Html, Selector};
use serde_json::Value as JsonValue;

use crate::cardigann::categories::map_site_category_to_torznab;
use crate::cardigann::filters::{apply_filters, matches_andmatch};
use crate::cardigann::schema::{CardigannDefinition, RowsDef, SelectorBlock};
use crate::cardigann::template::{TemplateContext, render_template};
use crate::http::{
    extract_infohash_from_magnet, is_magnet_uri, magnet_from_infohash, parse_flexible_date,
    parse_size_bytes, resolve_relative_url,
};
use crate::torznab::resolve_general_ref;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseKind {
    Html,
    Json,
    Xml,
}

impl ResponseKind {
    pub fn from_option(kind: Option<&str>) -> Self {
        match kind.map(str::to_ascii_lowercase).as_deref() {
            Some("json") => Self::Json,
            Some("xml") => Self::Xml,
            _ => Self::Html,
        }
    }
}

pub fn extract_releases(
    def: &CardigannDefinition,
    body: &str,
    kind: ResponseKind,
    base_ctx: &TemplateContext,
    sitelink: &str,
    now: DateTime<Utc>,
) -> Result<Vec<IndexerRelease>, ExtensionError> {
    let raw_rows = match kind {
        ResponseKind::Html => extract_html_rows(def, body, base_ctx, now)?,
        ResponseKind::Json => extract_json_rows(def, body, base_ctx, now)?,
        ResponseKind::Xml => extract_xml_rows(def, body, base_ctx, now)?,
    };

    let mut releases = Vec::with_capacity(raw_rows.len());
    for fields in raw_rows {
        let Some(release) = build_release(def, &fields, sitelink, now) else {
            continue;
        };
        if !passes_row_filters(&def.search.rows, &release.title, &base_ctx.keywords) {
            continue;
        }
        releases.push(release);
    }

    Ok(releases)
}

pub fn extract_html_single(
    html: &str,
    block: &SelectorBlock,
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Option<String> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    eval_html_selector_block(root, block, ctx, now)
}

pub fn check_html_errors(
    def: &CardigannDefinition,
    body: &str,
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Result<(), ExtensionError> {
    if def.search.error.is_empty() {
        return Ok(());
    }
    let doc = Html::parse_document(body);
    let root = doc.root_element();
    for err_block in &def.search.error {
        let selector = render_template(&err_block.selector, ctx);
        if !select_html_elements(root, &selector).is_empty() {
            let msg = err_block
                .message
                .as_ref()
                .and_then(|m| eval_html_selector_block(root, m, ctx, now))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    format!("indexer {} reported error matching '{selector}'", def.id)
                });
            return Err(ExtensionError::Unavailable { message: msg });
        }
    }
    Ok(())
}

fn passes_row_filters(rows: &RowsDef, title: &str, keywords: &str) -> bool {
    for filter in &rows.filters {
        if filter.name.eq_ignore_ascii_case("andmatch") {
            let pct = filter
                .args
                .as_ref()
                .and_then(|a| a.as_strings().into_iter().next())
                .and_then(|s| s.parse::<usize>().ok());
            if !matches_andmatch(title, keywords, pct) {
                return false;
            }
        }
    }
    true
}

fn build_release(
    def: &CardigannDefinition,
    fields: &IndexMap<String, String>,
    sitelink: &str,
    now: DateTime<Utc>,
) -> Option<IndexerRelease> {
    let title = fields.get("title").map(|s| s.trim()).unwrap_or("");
    if title.is_empty() {
        return None;
    }

    let raw_download = fields
        .get("download")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let raw_magnet = fields
        .get("magnet")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let raw_details = fields
        .get("details")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let raw_infohash = fields
        .get("infohash")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && *s != "0000000000000000000000000000000000000000");

    let mut download_url: Option<String> = None;
    let mut magnet_uri: Option<String> = None;

    if let Some(m) = raw_magnet
        && is_magnet_uri(m)
    {
        magnet_uri = Some(m.to_owned());
    }
    if let Some(d) = raw_download {
        if is_magnet_uri(d) {
            if magnet_uri.is_none() {
                magnet_uri = Some(d.to_owned());
            }
        } else {
            download_url = resolve_relative_url(sitelink, d).ok();
        }
    }

    let info_hash = raw_infohash
        .map(|h| h.to_ascii_lowercase())
        .or_else(|| magnet_uri.as_deref().and_then(extract_infohash_from_magnet));

    if magnet_uri.is_none()
        && let Some(hash) = info_hash.as_deref()
    {
        magnet_uri = Some(magnet_from_infohash(hash, Some(title)));
    }

    let size_bytes = fields.get("size").and_then(|s| parse_size_bytes(s));
    let seeders = fields.get("seeders").and_then(|s| parse_u32_flexible(s));
    let leechers = fields.get("leechers").and_then(|s| parse_u32_flexible(s));
    let published_at = fields.get("date").and_then(|s| parse_flexible_date(s, now));

    let mut categories = Vec::new();
    if let Some(cat_str) = fields.get("category") {
        for part in cat_str.split(',') {
            for id in map_site_category_to_torznab(&def.caps, part) {
                if !categories.contains(&id) {
                    categories.push(id);
                }
            }
        }
    }

    let guid = raw_details
        .and_then(|d| resolve_relative_url(sitelink, d).ok())
        .or_else(|| info_hash.clone())
        .or_else(|| download_url.clone())
        .or_else(|| magnet_uri.clone())
        .unwrap_or_else(|| title.to_owned());

    Some(IndexerRelease {
        guid,
        indexer_id: def.id.clone(),
        title: title.to_owned(),
        download_url,
        magnet_uri,
        info_hash,
        size_bytes,
        seeders,
        leechers,
        published_at,
        categories,
    })
}

fn parse_u32_flexible(raw: &str) -> Option<u32> {
    let digits: String = raw
        .trim()
        .replace(',', "")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok()
}

fn extract_html_rows(
    def: &CardigannDefinition,
    body: &str,
    base_ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Result<Vec<IndexMap<String, String>>, ExtensionError> {
    let doc = Html::parse_document(body);
    let root = doc.root_element();
    let row_sel = def
        .search
        .rows
        .selector
        .as_deref()
        .map(|s| render_template(s, base_ctx))
        .unwrap_or_default();
    if row_sel.is_empty() {
        return Ok(Vec::new());
    }

    let elements = select_html_elements(root, &row_sel);
    let skip = def.search.rows.after.unwrap_or(0);
    let mut rows = Vec::new();

    for element in elements.into_iter().skip(skip) {
        if let Some(remove_sel) = &def.search.rows.remove {
            let rendered = render_template(remove_sel, base_ctx);
            if !select_html_elements(element, &rendered).is_empty() {
                continue;
            }
        }

        let mut row_ctx = base_ctx.clone();
        let mut values = IndexMap::new();
        let mut failed_required = false;

        for (raw_field_name, block) in &def.search.fields {
            let (field_name, mode) = split_field_modifier(raw_field_name);
            let extracted = eval_html_selector_block(element, block, &row_ctx, now);
            match extracted {
                Some(val) => {
                    store_field_value(&mut values, &mut row_ctx.result, field_name, mode, val);
                }
                None => {
                    if !block.optional.unwrap_or(false) && !field_name.starts_with('_') {
                        failed_required = true;
                        break;
                    }
                }
            }
        }

        if !failed_required {
            rows.push(values);
        }
    }

    Ok(rows)
}

fn eval_html_selector_block(
    scope: ElementRef<'_>,
    block: &SelectorBlock,
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Option<String> {
    let raw_value = if let Some(text) = &block.text {
        Some(render_template(&text.as_string(), ctx))
    } else if !block.case.is_empty() && block.selector.is_none() {
        let mut matched = None;
        for (sel_key, out_val) in &block.case {
            if sel_key == "*" {
                matched = Some(render_template(&out_val.as_string(), ctx));
                break;
            }
            let rendered_sel = render_template(sel_key, ctx);
            if !select_html_elements(scope, &rendered_sel).is_empty() {
                matched = Some(render_template(&out_val.as_string(), ctx));
                break;
            }
        }
        matched
    } else if let Some(sel_tpl) = &block.selector {
        let sel = render_template(sel_tpl, ctx);
        let found = select_html_elements(scope, &sel).into_iter().next();
        found.and_then(|el| {
            let extracted = if let Some(attr) = &block.attribute {
                el.value().attr(attr).map(str::to_owned)
            } else {
                Some(element_text_excluding(el, block.remove.as_deref()))
            }?;
            if !block.case.is_empty() {
                Some(apply_case_map(&extracted, &block.case, ctx))
            } else {
                Some(extracted)
            }
        })
    } else {
        None
    };

    let value = match raw_value {
        Some(v) => v,
        None => {
            if let Some(default) = &block.default {
                render_template(&default.as_string(), ctx)
            } else {
                return None;
            }
        }
    };

    let filtered = apply_filters(value, &block.filters, ctx, now);
    if filtered.is_empty()
        && let Some(default) = &block.default
    {
        return Some(render_template(&default.as_string(), ctx));
    }
    Some(filtered)
}

fn element_text_excluding(el: ElementRef<'_>, remove_sel: Option<&str>) -> String {
    let Some(remove_str) = remove_sel.filter(|s| !s.trim().is_empty()) else {
        return el.text().collect::<String>().trim().to_owned();
    };
    let Ok(rem) = Selector::parse(remove_str) else {
        return el.text().collect::<String>().trim().to_owned();
    };
    let removed_ids: Vec<_> = el.select(&rem).map(|c| c.id()).collect();
    if removed_ids.is_empty() {
        return el.text().collect::<String>().trim().to_owned();
    }
    let mut out = String::new();
    let mut stack: Vec<_> = el.children().collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if removed_ids.contains(&node.id()) {
            continue;
        }
        match node.value() {
            scraper::node::Node::Text(t) => out.push_str(t),
            scraper::node::Node::Element(_) => {
                let mut children: Vec<_> = node.children().collect();
                children.reverse();
                stack.extend(children);
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}

// Cardigann CSS selectors frequently use jQuery :contains("...") and :not(:empty) pseudo-classes
// that cssparser/scraper do not support directly; strip and filter those in Rust.
fn select_html_elements<'a>(scope: ElementRef<'a>, raw_selector: &str) -> Vec<ElementRef<'a>> {
    let mut results = Vec::new();
    for part in split_selector_commas(raw_selector) {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (base_sel, contains_filter, require_non_empty) = strip_jquery_pseudos(trimmed);
        if base_sel.is_empty() {
            continue;
        }
        let Ok(parsed) = Selector::parse(&base_sel) else {
            continue;
        };
        for el in scope.select(&parsed) {
            if require_non_empty && el.text().collect::<String>().trim().is_empty() {
                continue;
            }
            if let Some(needle) = &contains_filter {
                let text = el.text().collect::<String>();
                if !text.contains(needle.as_str()) {
                    continue;
                }
            }
            results.push(el);
        }
    }
    results
}

fn split_selector_commas(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes: Option<char> = None;
    let mut depth = 0usize;
    for ch in input.chars() {
        if let Some(q) = in_quotes {
            if ch == q {
                in_quotes = None;
            }
            current.push(ch);
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quotes = Some(ch);
                current.push(ch);
            }
            '(' | '[' => {
                depth += 1;
                current.push(ch);
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_owned());
    }
    parts
}

fn strip_jquery_pseudos(selector: &str) -> (String, Option<String>, bool) {
    let mut cleaned = selector.to_owned();
    let mut require_non_empty = false;
    if cleaned.contains(":not(:empty)") {
        cleaned = cleaned.replace(":not(:empty)", "");
        require_non_empty = true;
    }

    let mut contains_needle = None;
    if let Some(idx) = cleaned.find(":contains(") {
        let after = &cleaned[idx + ":contains(".len()..];
        if let Some(end) = find_matching_paren(after) {
            let inner = after[..end].trim();
            let unquoted = inner
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(inner);
            contains_needle = Some(unquoted.to_owned());
            let mut rebuilt = String::new();
            rebuilt.push_str(&cleaned[..idx]);
            rebuilt.push_str(&after[end + 1..]);
            cleaned = rebuilt;
        }
    }

    (
        cleaned.trim().to_owned(),
        contains_needle,
        require_non_empty,
    )
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut in_quote: Option<char> = None;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch == ')' {
            return Some(idx);
        }
    }
    None
}

fn extract_json_rows(
    def: &CardigannDefinition,
    body: &str,
    base_ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Result<Vec<IndexMap<String, String>>, ExtensionError> {
    let root: JsonValue = serde_json::from_str(body).map_err(|e| ExtensionError::InvalidInput {
        message: format!("invalid json from {}: {e}", def.id),
    })?;

    if let Some(count_block) = &def.search.rows.count
        && let Some(sel) = &count_block.selector
    {
        let rendered = render_template(sel, base_ctx);
        if let Some(val) = select_json_path(&root, None, &rendered) {
            let count_str = json_scalar_to_string(val).unwrap_or_default();
            if count_str.trim() == "0" {
                return Ok(Vec::new());
            }
        }
    }

    let raw_selector = def
        .search
        .rows
        .selector
        .as_deref()
        .map(|s| render_template(s, base_ctx))
        .unwrap_or_else(|| "$".to_owned());

    let (base_path, has_filter) = parse_json_has_filter(&raw_selector);
    let selected = select_json_path(&root, None, &base_path);
    let Some(target) = selected else {
        if def
            .search
            .rows
            .missing_attribute_equals_no_results
            .unwrap_or(false)
            || def.search.rows.optional.unwrap_or(false)
        {
            return Ok(Vec::new());
        }
        return Ok(Vec::new());
    };

    let mut parent_items: Vec<&JsonValue> = match target {
        JsonValue::Array(arr) => arr.iter().collect(),
        JsonValue::Object(map) => map.values().collect(),
        other => vec![other],
    };

    if let Some((field, needle)) = has_filter {
        parent_items.retain(|item| {
            select_json_path(item, None, &field)
                .and_then(json_scalar_to_string)
                .is_some_and(|v| v.contains(&needle))
        });
    }

    let mut row_pairs: Vec<(&JsonValue, Option<&JsonValue>)> = Vec::new();
    if let Some(attr) = &def.search.rows.attribute {
        let multiple = def.search.rows.multiple.unwrap_or(false);
        for parent in parent_items {
            match select_json_path(parent, None, attr) {
                Some(JsonValue::Array(children)) if multiple => {
                    for child in children {
                        row_pairs.push((child, Some(parent)));
                    }
                }
                Some(child) => {
                    row_pairs.push((child, Some(parent)));
                }
                None => {
                    if !def
                        .search
                        .rows
                        .missing_attribute_equals_no_results
                        .unwrap_or(false)
                    {
                        row_pairs.push((parent, None));
                    }
                }
            }
        }
    } else {
        for item in parent_items {
            row_pairs.push((item, None));
        }
    }

    let skip = def.search.rows.after.unwrap_or(0);
    let mut rows = Vec::new();
    for (item, parent) in row_pairs.into_iter().skip(skip) {
        let mut row_ctx = base_ctx.clone();
        let mut values = IndexMap::new();
        let mut failed_required = false;

        for (raw_field_name, block) in &def.search.fields {
            let (field_name, mode) = split_field_modifier(raw_field_name);
            let extracted = eval_json_selector_block(item, parent, block, &row_ctx, now);
            match extracted {
                Some(val) => {
                    store_field_value(&mut values, &mut row_ctx.result, field_name, mode, val);
                }
                None => {
                    if !block.optional.unwrap_or(false) && !field_name.starts_with('_') {
                        failed_required = true;
                        break;
                    }
                }
            }
        }

        if !failed_required {
            rows.push(values);
        }
    }

    Ok(rows)
}

fn eval_json_selector_block(
    item: &JsonValue,
    parent: Option<&JsonValue>,
    block: &SelectorBlock,
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Option<String> {
    let raw_value = if let Some(text) = &block.text {
        Some(render_template(&text.as_string(), ctx))
    } else if let Some(sel_tpl) = &block.selector {
        let sel = render_template(sel_tpl, ctx);
        select_json_path(item, parent, &sel)
            .and_then(json_scalar_to_string)
            .map(|v| {
                if !block.case.is_empty() {
                    apply_case_map(&v, &block.case, ctx)
                } else {
                    v
                }
            })
    } else {
        None
    };

    let value = match raw_value {
        Some(v) => v,
        None => {
            if let Some(default) = &block.default {
                render_template(&default.as_string(), ctx)
            } else {
                return None;
            }
        }
    };

    let filtered = apply_filters(value, &block.filters, ctx, now);
    if filtered.is_empty()
        && let Some(default) = &block.default
    {
        return Some(render_template(&default.as_string(), ctx));
    }
    Some(filtered)
}

fn parse_json_has_filter(selector: &str) -> (String, Option<(String, String)>) {
    let Some(idx) = selector.find(":has(") else {
        return (selector.trim().to_owned(), None);
    };
    let base = selector[..idx].trim().to_owned();
    let rest = &selector[idx + ":has(".len()..];
    let inner = rest.strip_suffix(')').unwrap_or(rest);
    if let Some(c_idx) = inner.find(":contains(") {
        let field = inner[..c_idx].trim().to_owned();
        let needle = inner[c_idx + ":contains(".len()..]
            .strip_suffix(')')
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .to_owned();
        if !field.is_empty() && !needle.is_empty() {
            return (base, Some((field, needle)));
        }
    }
    (base, None)
}

fn select_json_path<'a>(
    item: &'a JsonValue,
    parent: Option<&'a JsonValue>,
    path: &str,
) -> Option<&'a JsonValue> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "$" {
        return Some(item);
    }

    let (mut current, rest) = if let Some(after_parent) = trimmed.strip_prefix("..") {
        (parent?, after_parent)
    } else if let Some(after_root) = trimmed.strip_prefix("$.") {
        (item, after_root)
    } else if let Some(after_root) = trimmed.strip_prefix('$') {
        (item, after_root)
    } else {
        (item, trimmed)
    };

    for segment in rest.split('.').filter(|s| !s.is_empty()) {
        if let Some(bracket_idx) = segment.find('[') {
            let key = &segment[..bracket_idx];
            if !key.is_empty() {
                current = current.get(key)?;
            }
            let mut rem = &segment[bracket_idx..];
            while let Some(after_open) = rem.strip_prefix('[') {
                let close = after_open.find(']')?;
                let idx_str = &after_open[..close];
                let idx = idx_str.parse::<usize>().ok()?;
                current = current.get(idx)?;
                rem = &after_open[close + 1..];
            }
        } else {
            current = current.get(segment)?;
        }
    }

    Some(current)
}

fn json_scalar_to_string(val: &JsonValue) -> Option<String> {
    match val {
        JsonValue::Null => None,
        JsonValue::String(s) => Some(s.clone()),
        JsonValue::Number(n) => Some(n.to_string()),
        JsonValue::Bool(b) => Some(b.to_string()),
        JsonValue::Array(arr) => {
            let parts: Vec<String> = arr.iter().filter_map(json_scalar_to_string).collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(","))
            }
        }
        JsonValue::Object(_) => Some(val.to_string()),
    }
}

#[derive(Debug, Clone, Default)]
struct XmlNode {
    name: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<XmlNode>,
}

fn parse_xml_tree(xml: &str) -> Result<XmlNode, ExtensionError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut stack: Vec<XmlNode> = vec![XmlNode {
        name: "__root__".to_owned(),
        ..Default::default()
    }];

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = e.name().as_ref().to_owned();
                let attrs = e
                    .attributes()
                    .flatten()
                    .filter_map(|a| {
                        let k = a.key.as_ref().to_owned();
                        let v = a
                            .normalized_value(XmlVersion::Implicit1_0)
                            .ok()?
                            .into_owned();
                        Some((k, v))
                    })
                    .collect();
                stack.push(XmlNode {
                    name,
                    attrs,
                    text: String::new(),
                    children: Vec::new(),
                });
            }
            Ok(Event::Empty(e)) => {
                let name = e.name().as_ref().to_owned();
                let attrs = e
                    .attributes()
                    .flatten()
                    .filter_map(|a| {
                        let k = a.key.as_ref().to_owned();
                        let v = a
                            .normalized_value(XmlVersion::Implicit1_0)
                            .ok()?
                            .into_owned();
                        Some((k, v))
                    })
                    .collect();
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(XmlNode {
                        name,
                        attrs,
                        text: String::new(),
                        children: Vec::new(),
                    });
                }
            }
            Ok(Event::Text(e)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&e.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&resolve_general_ref(&e));
                }
            }
            Ok(Event::CData(e)) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(e.as_ref());
                }
            }
            Ok(Event::End(_)) => {
                if stack.len() > 1 {
                    let completed = stack.pop().expect("stack len > 1");
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(completed);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ExtensionError::InvalidInput {
                    message: format!("invalid xml payload: {e}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(stack.into_iter().next().unwrap_or_default())
}

fn select_xml_nodes<'a>(root: &'a XmlNode, selector: &str) -> Vec<&'a XmlNode> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let segments: Vec<&str> = trimmed
        .split(['>', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return Vec::new();
    }

    let mut current: Vec<&XmlNode> = find_descendants_matching(root, segments[0]);
    for seg in &segments[1..] {
        let mut next = Vec::new();
        for node in current {
            next.extend(find_descendants_matching(node, seg));
        }
        current = next;
    }
    current
}

fn find_descendants_matching<'a>(node: &'a XmlNode, spec: &str) -> Vec<&'a XmlNode> {
    let (tag_spec, attr_filter) = parse_xml_attr_spec(spec);
    let mut out = Vec::new();
    for child in &node.children {
        if xml_node_matches(child, tag_spec, attr_filter.as_ref()) {
            out.push(child);
        }
        out.extend(find_descendants_matching(child, spec));
    }
    out
}

fn parse_xml_attr_spec(spec: &str) -> (&str, Option<(String, String)>) {
    let Some(open) = spec.find('[') else {
        return (spec, None);
    };
    let tag = &spec[..open];
    let inner = spec[open + 1..].strip_suffix(']').unwrap_or("");
    if let Some((k, v)) = inner.split_once('=') {
        return (
            tag,
            Some((
                k.trim().to_owned(),
                v.trim().trim_matches('"').trim_matches('\'').to_owned(),
            )),
        );
    }
    (tag, None)
}

fn xml_node_matches(node: &XmlNode, tag: &str, attr_filter: Option<&(String, String)>) -> bool {
    let local = node.name.rsplit(':').next().unwrap_or(&node.name);
    let name_ok = tag.is_empty()
        || tag == "*"
        || node.name.eq_ignore_ascii_case(tag)
        || local.eq_ignore_ascii_case(tag);
    if !name_ok {
        return false;
    }
    if let Some((k, v)) = attr_filter {
        return node
            .attrs
            .iter()
            .any(|(ak, av)| ak.eq_ignore_ascii_case(k) && av == v);
    }
    true
}

fn extract_xml_rows(
    def: &CardigannDefinition,
    body: &str,
    base_ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Result<Vec<IndexMap<String, String>>, ExtensionError> {
    let root = parse_xml_tree(body)?;
    let row_sel = def
        .search
        .rows
        .selector
        .as_deref()
        .map(|s| render_template(s, base_ctx))
        .unwrap_or_else(|| "item".to_owned());

    let elements = select_xml_nodes(&root, &row_sel);
    let skip = def.search.rows.after.unwrap_or(0);
    let mut rows = Vec::new();

    for element in elements.into_iter().skip(skip) {
        let mut row_ctx = base_ctx.clone();
        let mut values = IndexMap::new();
        let mut failed_required = false;

        for (raw_field_name, block) in &def.search.fields {
            let (field_name, mode) = split_field_modifier(raw_field_name);
            let extracted = eval_xml_selector_block(element, block, &row_ctx, now);
            match extracted {
                Some(val) => {
                    store_field_value(&mut values, &mut row_ctx.result, field_name, mode, val);
                }
                None => {
                    if !block.optional.unwrap_or(false) && !field_name.starts_with('_') {
                        failed_required = true;
                        break;
                    }
                }
            }
        }

        if !failed_required {
            rows.push(values);
        }
    }

    Ok(rows)
}

fn eval_xml_selector_block(
    scope: &XmlNode,
    block: &SelectorBlock,
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> Option<String> {
    let raw_value = if let Some(text) = &block.text {
        Some(render_template(&text.as_string(), ctx))
    } else if let Some(sel_tpl) = &block.selector {
        let sel = render_template(sel_tpl, ctx);
        select_xml_nodes(scope, &sel)
            .into_iter()
            .next()
            .and_then(|node| {
                let extracted = if let Some(attr) = &block.attribute {
                    node.attrs
                        .iter()
                        .find(|(k, _)| k.eq_ignore_ascii_case(attr))
                        .map(|(_, v)| v.clone())
                } else {
                    Some(node.text.trim().to_owned())
                }?;
                if !block.case.is_empty() {
                    Some(apply_case_map(&extracted, &block.case, ctx))
                } else {
                    Some(extracted)
                }
            })
    } else {
        None
    };

    let value = match raw_value {
        Some(v) => v,
        None => {
            if let Some(default) = &block.default {
                render_template(&default.as_string(), ctx)
            } else {
                return None;
            }
        }
    };

    let filtered = apply_filters(value, &block.filters, ctx, now);
    if filtered.is_empty()
        && let Some(default) = &block.default
    {
        return Some(render_template(&default.as_string(), ctx));
    }
    Some(filtered)
}

fn apply_case_map(
    extracted: &str,
    case_map: &IndexMap<String, crate::cardigann::schema::Scalar>,
    ctx: &TemplateContext,
) -> String {
    for (k, v) in case_map {
        if k != "*" && k.eq_ignore_ascii_case(extracted.trim()) {
            return render_template(&v.as_string(), ctx);
        }
    }
    if let Some(wild) = case_map.get("*") {
        return render_template(&wild.as_string(), ctx);
    }
    extracted.to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldMode {
    Replace,
    Append,
    NoAppend,
}

fn split_field_modifier(raw: &str) -> (&str, FieldMode) {
    if let Some((name, modifier)) = raw.split_once('|') {
        let mode = match modifier {
            "append" => FieldMode::Append,
            "noappend" => FieldMode::NoAppend,
            _ => FieldMode::Replace,
        };
        (name, mode)
    } else {
        (raw, FieldMode::Replace)
    }
}

fn store_field_value(
    values: &mut IndexMap<String, String>,
    result_ctx: &mut IndexMap<String, String>,
    field_name: &str,
    mode: FieldMode,
    val: String,
) {
    match mode {
        FieldMode::Append => {
            let entry = values.entry(field_name.to_owned()).or_default();
            if field_name == "category" && !entry.is_empty() && !val.is_empty() {
                entry.push(',');
            }
            entry.push_str(&val);
            result_ctx.insert(field_name.to_owned(), entry.clone());
        }
        FieldMode::NoAppend => {
            if !values.contains_key(field_name) {
                values.insert(field_name.to_owned(), val.clone());
                result_ctx.insert(field_name.to_owned(), val);
            }
        }
        FieldMode::Replace => {
            values.insert(field_name.to_owned(), val.clone());
            result_ctx.insert(field_name.to_owned(), val);
        }
    }
}
