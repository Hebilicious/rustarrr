use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use reqwest::Method;
use rustarrr_domain::{ExtensionError, Indexer, IndexerQuery, IndexerRelease, MediaKind};
use url::Url;

use crate::http::{
    HttpClient, HttpResponse, ResolvedDownload, check_http_status, extract_infohash_from_magnet,
    is_magnet_uri, magnet_from_infohash, parse_flexible_date, parse_size_bytes, redact_url,
};
use crate::solver::{FlareSolverrClient, is_cloudflare_challenge};

#[derive(Debug, Clone)]
pub struct TorznabConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub categories: Vec<u32>,
    pub solver_url: Option<String>,
    pub resolve_download_redirects: bool,
    pub timeout: Duration,
}

impl TorznabConfig {
    pub fn new(id: impl Into<String>, base_url: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: id.clone(),
            id,
            base_url: base_url.into(),
            api_key: None,
            categories: Vec::new(),
            solver_url: None,
            resolve_download_redirects: false,
            timeout: Duration::from_secs(15),
        }
    }
}

pub struct TorznabIndexer {
    config: TorznabConfig,
    http: HttpClient,
    solver: Option<FlareSolverrClient>,
}

impl TorznabIndexer {
    pub fn new(config: TorznabConfig) -> Result<Self, ExtensionError> {
        let http = HttpClient::new(config.timeout)?;
        let solver = config
            .solver_url
            .clone()
            .map(|url| FlareSolverrClient::new(url, http.clone()));
        Ok(Self {
            config,
            http,
            solver,
        })
    }

    pub fn config(&self) -> &TorznabConfig {
        &self.config
    }

    pub async fn resolve_magnet(
        &self,
        download_url: &str,
    ) -> Result<Option<String>, ExtensionError> {
        match self.http.resolve_download_url(download_url, None).await? {
            ResolvedDownload::Magnet(magnet) => Ok(Some(magnet)),
            ResolvedDownload::TorrentBytes(_) | ResolvedDownload::RedirectedUrl(_) => Ok(None),
        }
    }

    async fn fetch_xml(&self, url: &str) -> Result<HttpResponse, ExtensionError> {
        let resp = match &self.solver {
            Some(solver) => solver.fetch(Method::GET, url, None, None, true).await?,
            None => {
                let r = self
                    .http
                    .request(Method::GET, url, None, None, true)
                    .await?;
                if is_cloudflare_challenge(r.status, &r.headers, &r.body) {
                    return Err(ExtensionError::Unavailable {
                        message: "cloudflare challenge (no solver configured)".to_owned(),
                    });
                }
                r
            }
        };
        check_http_status(&resp, &self.config.id)?;
        Ok(resp)
    }

    fn build_search_url(&self, query: Option<&IndexerQuery>) -> Result<String, ExtensionError> {
        let mut url =
            Url::parse(&self.config.base_url).map_err(|e| ExtensionError::InvalidInput {
                message: format!(
                    "invalid torznab base_url '{}': {e}",
                    redact_url(&self.config.base_url)
                ),
            })?;

        {
            let mut pairs = url.query_pairs_mut();
            if let Some(key) = self.config.api_key.as_deref().filter(|k| !k.is_empty()) {
                pairs.append_pair("apikey", key);
            }

            if let Some(q) = query {
                let mode = match q.kind {
                    Some(MediaKind::Movie) => "movie",
                    Some(MediaKind::Series | MediaKind::Anime) => "tvsearch",
                    None => "search",
                };
                pairs.append_pair("t", mode);

                if let Some(text) = q.text.as_deref().filter(|s| !s.trim().is_empty()) {
                    pairs.append_pair("q", text.trim());
                }
                if let Some(imdb) = q.imdb_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    pairs.append_pair("imdbid", imdb.trim());
                }
                if let Some(tmdb) = q.tmdb_id {
                    pairs.append_pair("tmdbid", &tmdb.to_string());
                }
                if let Some(tvdb) = q.tvdb_id {
                    pairs.append_pair("tvdbid", &tvdb.to_string());
                }
                if let Some(season) = q.season {
                    pairs.append_pair("season", &season.to_string());
                }
                if let Some(ep) = q.episode {
                    pairs.append_pair("ep", &ep.to_string());
                }
                let cats = if q.categories.is_empty() {
                    &self.config.categories
                } else {
                    &q.categories
                };
                if !cats.is_empty() {
                    let joined = cats
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    pairs.append_pair("cat", &joined);
                }
                if let Some(limit) = q.limit {
                    pairs.append_pair("limit", &limit.to_string());
                }
            } else {
                pairs.append_pair("t", "search");
                if !self.config.categories.is_empty() {
                    let joined = self
                        .config
                        .categories
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(",");
                    pairs.append_pair("cat", &joined);
                }
            }
        }

        Ok(url.to_string())
    }

    fn build_caps_url(&self) -> Result<String, ExtensionError> {
        let mut url =
            Url::parse(&self.config.base_url).map_err(|e| ExtensionError::InvalidInput {
                message: format!(
                    "invalid torznab base_url '{}': {e}",
                    redact_url(&self.config.base_url)
                ),
            })?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("t", "caps");
            if let Some(key) = self.config.api_key.as_deref().filter(|k| !k.is_empty()) {
                pairs.append_pair("apikey", key);
            }
        }
        Ok(url.to_string())
    }

    async fn resolve_redirects_if_enabled(
        &self,
        mut releases: Vec<IndexerRelease>,
    ) -> Result<Vec<IndexerRelease>, ExtensionError> {
        if !self.config.resolve_download_redirects {
            return Ok(releases);
        }
        for release in &mut releases {
            if release.magnet_uri.is_some() {
                continue;
            }
            if let Some(url) = release.download_url.as_deref()
                && let Ok(Some(magnet)) = self.resolve_magnet(url).await
            {
                if release.info_hash.is_none() {
                    release.info_hash = extract_infohash_from_magnet(&magnet);
                }
                release.magnet_uri = Some(magnet);
            }
        }
        Ok(releases)
    }
}

#[async_trait]
impl Indexer for TorznabIndexer {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &IndexerQuery) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let url = self.build_search_url(Some(query))?;
        let resp = self.fetch_xml(&url).await?;
        let releases = parse_torznab_rss(&resp.body, &self.config.id)?;
        self.resolve_redirects_if_enabled(releases).await
    }

    async fn feed(&self) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let url = self.build_search_url(None)?;
        let resp = self.fetch_xml(&url).await?;
        let releases = parse_torznab_rss(&resp.body, &self.config.id)?;
        self.resolve_redirects_if_enabled(releases).await
    }

    async fn test(&self) -> Result<(), ExtensionError> {
        let url = self.build_caps_url()?;
        let resp = self.fetch_xml(&url).await?;
        check_torznab_error_xml(&resp.body)?;
        if resp.body.contains("<caps") || resp.body.contains("<rss") || resp.body.contains("<feed")
        {
            return Ok(());
        }
        Err(ExtensionError::Unavailable {
            message: format!("unexpected torznab caps payload from {}", self.config.id),
        })
    }
}

#[derive(Default)]
struct RawRssItem {
    title: String,
    guid: Option<String>,
    guid_is_permalink: bool,
    link: Option<String>,
    enclosure_url: Option<String>,
    enclosure_length: Option<u64>,
    magnet_attr: Option<String>,
    info_hash: Option<String>,
    size_bytes: Option<u64>,
    seeders: Option<u32>,
    peers: Option<u32>,
    leechers: Option<u32>,
    pub_date: Option<String>,
    categories: Vec<u32>,
}

pub fn check_torznab_error_xml(xml: &str) -> Result<(), ExtensionError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if local_name(e.name().as_ref()).eq_ignore_ascii_case("error") {
                    let code = attr_value(&e, "code").unwrap_or_default();
                    let desc = attr_value(&e, "description")
                        .unwrap_or_else(|| format!("torznab error {code}"));
                    return Err(match code.as_str() {
                        "100" | "101" | "102" | "103" => ExtensionError::Unauthorized {
                            message: format!("torznab error {code}: {desc}"),
                        },
                        "429" | "500" if desc.to_ascii_lowercase().contains("limit") => {
                            ExtensionError::RateLimited {
                                message: format!("torznab error {code}: {desc}"),
                                retry_after_secs: None,
                            }
                        }
                        _ => ExtensionError::Unavailable {
                            message: format!("torznab error {code}: {desc}"),
                        },
                    });
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ExtensionError::InvalidInput {
                    message: format!("invalid torznab xml: {e}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}

pub fn parse_torznab_rss(
    xml: &str,
    indexer_id: &str,
) -> Result<Vec<IndexerRelease>, ExtensionError> {
    check_torznab_error_xml(xml)?;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let now = Utc::now();

    let mut releases = Vec::new();
    let mut current: Option<RawRssItem> = None;
    let mut current_tag: Option<String> = None;
    let mut current_text = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let raw_name = e.name().as_ref().to_owned();
                let local = local_name(&raw_name).to_ascii_lowercase();
                if local == "item" || local == "entry" {
                    current = Some(RawRssItem::default());
                    current_tag = None;
                    current_text.clear();
                } else if let Some(item) = current.as_mut() {
                    handle_item_tag_attrs(item, &e, &raw_name, &local);
                    current_tag = Some(raw_name.to_ascii_lowercase());
                    current_text.clear();
                }
            }
            Ok(Event::Empty(e)) => {
                if let Some(item) = current.as_mut() {
                    let raw_name = e.name().as_ref().to_owned();
                    let local = local_name(&raw_name).to_ascii_lowercase();
                    handle_item_tag_attrs(item, &e, &raw_name, &local);
                }
            }
            Ok(Event::Text(e)) => {
                if current.is_some() && current_tag.is_some() {
                    current_text.push_str(&e.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if current.is_some() && current_tag.is_some() {
                    current_text.push_str(&resolve_general_ref(&e));
                }
            }
            Ok(Event::CData(e)) => {
                if current.is_some() && current_tag.is_some() {
                    current_text.push_str(e.as_ref());
                }
            }
            Ok(Event::End(e)) => {
                let local = local_name(e.name().as_ref()).to_ascii_lowercase();
                if local == "item" || local == "entry" {
                    if let Some(item) = current.take()
                        && let Some(release) = finalize_rss_item(item, indexer_id, now)
                    {
                        releases.push(release);
                    }
                    current_tag = None;
                    current_text.clear();
                } else {
                    if let (Some(item), Some(tag)) = (current.as_mut(), current_tag.take()) {
                        apply_item_text(item, &tag, &current_text);
                    }
                    current_text.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(ExtensionError::InvalidInput {
                    message: format!("malformed rss xml: {e}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(releases)
}

fn handle_item_tag_attrs(item: &mut RawRssItem, e: &BytesStart<'_>, raw_name: &str, local: &str) {
    if local == "attr" && (raw_name.contains(':') || raw_name.eq_ignore_ascii_case("attr")) {
        if let (Some(name), Some(value)) = (attr_value(e, "name"), attr_value(e, "value")) {
            match name.to_ascii_lowercase().as_str() {
                "seeders" => {
                    item.seeders = value.trim().parse::<u32>().ok();
                }
                "peers" => {
                    item.peers = value.trim().parse::<u32>().ok();
                }
                "leechers" => {
                    item.leechers = value.trim().parse::<u32>().ok();
                }
                "size" => {
                    item.size_bytes = parse_size_bytes(&value);
                }
                "infohash" => {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        item.info_hash = Some(trimmed.to_ascii_lowercase());
                    }
                }
                "magneturl" => {
                    if is_magnet_uri(&value) {
                        item.magnet_attr = Some(value.trim().to_owned());
                    }
                }
                "category" => {
                    if let Ok(cat) = value.trim().parse::<u32>()
                        && !item.categories.contains(&cat)
                    {
                        item.categories.push(cat);
                    }
                }
                _ => {}
            }
        }
    } else if local == "enclosure" {
        if let Some(url) = attr_value(e, "url") {
            item.enclosure_url = Some(url);
        }
        if let Some(len) = attr_value(e, "length").and_then(|v| v.parse::<u64>().ok()) {
            item.enclosure_length = Some(len);
        }
    } else if local == "link" {
        if let Some(href) = attr_value(e, "href")
            && item.link.is_none()
        {
            item.link = Some(href);
        }
    } else if local == "guid" {
        item.guid_is_permalink = attr_value(e, "isPermaLink")
            .map(|v| !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
    }
}

fn apply_item_text(item: &mut RawRssItem, tag: &str, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let local = tag.rsplit(':').next().unwrap_or(tag);
    match (tag, local) {
        (_, "title") => item.title.push_str(trimmed),
        (_, "guid") => item.guid = Some(trimmed.to_owned()),
        (_, "link") => item.link = Some(trimmed.to_owned()),
        (_, "pubdate") | (_, "published") | (_, "updated") => {
            item.pub_date = Some(trimmed.to_owned());
        }
        (_, "size") => {
            if item.size_bytes.is_none() {
                item.size_bytes = parse_size_bytes(trimmed);
            }
        }
        (_, "seeders") => {
            if item.seeders.is_none() {
                item.seeders = trimmed.parse::<u32>().ok();
            }
        }
        (_, "leechers") => {
            if item.leechers.is_none() {
                item.leechers = trimmed.parse::<u32>().ok();
            }
        }
        (_, "infohash") => {
            if item.info_hash.is_none() {
                item.info_hash = Some(trimmed.to_ascii_lowercase());
            }
        }
        (_, "category") => {
            if let Ok(cat) = trimmed.parse::<u32>()
                && !item.categories.contains(&cat)
            {
                item.categories.push(cat);
            }
        }
        _ => {}
    }
}

fn finalize_rss_item(
    item: RawRssItem,
    indexer_id: &str,
    now: chrono::DateTime<Utc>,
) -> Option<IndexerRelease> {
    if item.title.trim().is_empty() {
        return None;
    }

    let mut download_url: Option<String> = None;
    let mut magnet_uri: Option<String> = None;

    for value in [
        item.magnet_attr.as_deref(),
        item.enclosure_url.as_deref(),
        item.link.as_deref(),
        item.guid.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if is_magnet_uri(value) {
            if magnet_uri.is_none() {
                magnet_uri = Some(value.to_owned());
            }
        } else if download_url.is_none()
            && (value.starts_with("http://") || value.starts_with("https://"))
        {
            download_url = Some(value.to_owned());
        }
    }

    let mut info_hash = item
        .info_hash
        .or_else(|| magnet_uri.as_deref().and_then(extract_infohash_from_magnet));

    if info_hash.is_none()
        && !item.guid_is_permalink
        && let Some(guid) = item.guid.as_deref()
        && is_btih_hash(guid)
    {
        info_hash = Some(guid.to_ascii_lowercase());
    }

    if magnet_uri.is_none()
        && let Some(hash) = info_hash.as_deref()
    {
        magnet_uri = Some(magnet_from_infohash(hash, Some(&item.title)));
    }

    let leechers = item.leechers.or_else(|| match (item.peers, item.seeders) {
        (Some(peers), Some(seeders)) => Some(peers.saturating_sub(seeders)),
        (Some(peers), None) => Some(peers),
        _ => None,
    });

    let size_bytes = item.size_bytes.or(item.enclosure_length);
    let published_at = item
        .pub_date
        .as_deref()
        .and_then(|raw| parse_flexible_date(raw, now));

    let guid = item
        .guid
        .or_else(|| info_hash.clone())
        .or_else(|| download_url.clone())
        .or_else(|| magnet_uri.clone())
        .unwrap_or_else(|| item.title.clone());

    Some(IndexerRelease {
        guid,
        indexer_id: indexer_id.to_owned(),
        title: item.title,
        download_url,
        magnet_uri,
        info_hash,
        size_bytes,
        seeders: item.seeders,
        leechers,
        published_at,
        categories: item.categories,
    })
}

fn is_btih_hash(value: &str) -> bool {
    let trimmed = value.trim();
    (trimmed.len() == 40 && trimmed.chars().all(|c| c.is_ascii_hexdigit()))
        || (trimmed.len() == 32
            && trimmed
                .chars()
                .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c)))
}

fn local_name(full: &str) -> &str {
    full.rsplit(':').next().unwrap_or(full)
}

fn attr_value(e: &BytesStart<'_>, key: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        let name = attr.key.as_ref();
        if name.eq_ignore_ascii_case(key) {
            return attr
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned());
        }
    }
    None
}

pub(crate) fn resolve_general_ref(e: &BytesRef<'_>) -> String {
    if let Ok(Some(ch)) = e.resolve_char_ref() {
        return ch.to_string();
    }
    if let Some(resolved) = quick_xml::escape::resolve_xml_entity(e.as_ref()) {
        return resolved.to_owned();
    }
    format!("&{};", e.as_ref())
}
