use chrono::{Datelike, Utc};
use fancy_regex::Regex;
use indexmap::IndexMap;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

#[derive(Debug, Clone, Default)]
pub struct TemplateContext {
    pub keywords: String,
    pub raw_keywords: String,
    pub imdb_id: String,
    pub imdb_id_short: String,
    pub tmdb_id: String,
    pub tvdb_id: String,
    pub season: String,
    pub ep: String,
    pub year: String,
    pub categories: Vec<String>,
    pub config: IndexMap<String, String>,
    pub result: IndexMap<String, String>,
    pub dot: Option<String>,
}

#[derive(Debug, Clone)]
enum Value {
    Str(String),
    List(Vec<String>),
    Bool(bool),
}

impl Value {
    fn as_str(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::List(list) => list.join(","),
            Self::Bool(b) => {
                if *b {
                    "true".to_owned()
                } else {
                    String::new()
                }
            }
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Str(s) => !s.is_empty() && !s.eq_ignore_ascii_case("false"),
            Self::List(list) => !list.is_empty(),
        }
    }

    fn as_list(&self) -> Vec<String> {
        match self {
            Self::List(list) => list.clone(),
            Self::Str(s) if !s.is_empty() => vec![s.clone()],
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Expr(String),
    If {
        branches: Vec<(String, Vec<Node>)>,
        else_branch: Vec<Node>,
    },
    Range {
        expr: String,
        body: Vec<Node>,
    },
}

pub fn render_template(template: &str, ctx: &TemplateContext) -> String {
    if !template.contains("{{") {
        return template.to_owned();
    }
    let tokens = tokenize_template(template);
    let mut pos = 0;
    let nodes = parse_nodes(&tokens, &mut pos, &[], 0);
    let mut out = String::new();
    eval_nodes(&nodes, ctx, &mut out);
    out
}

#[derive(Debug, Clone)]
enum TemplateToken {
    Text(String),
    Tag(String),
}

fn tokenize_template(input: &str) -> Vec<TemplateToken> {
    let mut tokens = Vec::new();
    let mut rest = input;
    let mut trim_next_left = false;

    while let Some(start) = rest.find("{{") {
        let before = &rest[..start];
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            let text = if trim_next_left {
                before.trim_start()
            } else {
                before
            };
            if !text.is_empty() {
                tokens.push(TemplateToken::Text(text.to_owned()));
            }
            tokens.push(TemplateToken::Text(rest[start..].to_owned()));
            return tokens;
        };

        let raw_tag = &after_open[..end];
        let trim_prev_right = raw_tag.starts_with('-');
        let trim_right = raw_tag.ends_with('-');
        let mut text = before;
        if trim_next_left {
            text = text.trim_start();
        }
        if trim_prev_right {
            text = text.trim_end();
        }
        if !text.is_empty() {
            tokens.push(TemplateToken::Text(text.to_owned()));
        }

        let tag_body = raw_tag
            .strip_prefix('-')
            .unwrap_or(raw_tag)
            .strip_suffix('-')
            .unwrap_or(raw_tag)
            .trim();
        tokens.push(TemplateToken::Tag(tag_body.to_owned()));

        rest = &after_open[end + 2..];
        trim_next_left = trim_right;
    }

    let trailing = if trim_next_left {
        rest.trim_start()
    } else {
        rest
    };
    if !trailing.is_empty() {
        tokens.push(TemplateToken::Text(trailing.to_owned()));
    }

    tokens
}

fn parse_nodes(
    tokens: &[TemplateToken],
    pos: &mut usize,
    stop_words: &[&str],
    depth: usize,
) -> Vec<Node> {
    if depth >= MAX_GROUP_DEPTH {
        *pos = tokens.len();
        return Vec::new();
    }
    let mut nodes = Vec::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            TemplateToken::Text(t) => {
                nodes.push(Node::Text(t.clone()));
                *pos += 1;
            }
            TemplateToken::Tag(tag) => {
                let first_word = tag.split_whitespace().next().unwrap_or("");
                if stop_words.contains(&first_word) {
                    break;
                }
                if let Some(cond) = tag.strip_prefix("if ") {
                    *pos += 1;
                    let mut branches = Vec::new();
                    let first_body = parse_nodes(tokens, pos, &["else", "end"], depth + 1);
                    branches.push((cond.trim().to_owned(), first_body));
                    let mut else_branch = Vec::new();

                    while *pos < tokens.len() {
                        let TemplateToken::Tag(next_tag) = &tokens[*pos] else {
                            break;
                        };
                        if next_tag == "end" {
                            *pos += 1;
                            break;
                        } else if let Some(elif_cond) = next_tag.strip_prefix("else if ") {
                            *pos += 1;
                            let body = parse_nodes(tokens, pos, &["else", "end"], depth + 1);
                            branches.push((elif_cond.trim().to_owned(), body));
                        } else if next_tag == "else" {
                            *pos += 1;
                            else_branch = parse_nodes(tokens, pos, &["end"], depth + 1);
                            if matches!(tokens.get(*pos), Some(TemplateToken::Tag(t)) if t == "end")
                            {
                                *pos += 1;
                            }
                            break;
                        } else {
                            *pos += 1;
                            break;
                        }
                    }

                    nodes.push(Node::If {
                        branches,
                        else_branch,
                    });
                } else if let Some(expr) = tag.strip_prefix("range ") {
                    *pos += 1;
                    let body = parse_nodes(tokens, pos, &["end"], depth + 1);
                    if matches!(tokens.get(*pos), Some(TemplateToken::Tag(t)) if t == "end") {
                        *pos += 1;
                    }
                    nodes.push(Node::Range {
                        expr: expr.trim().to_owned(),
                        body,
                    });
                } else if tag == "end" || tag == "else" {
                    *pos += 1;
                } else {
                    nodes.push(Node::Expr(tag.clone()));
                    *pos += 1;
                }
            }
        }
    }
    nodes
}

fn eval_nodes(nodes: &[Node], ctx: &TemplateContext, out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Expr(expr) => {
                let val = eval_expr(expr, ctx);
                out.push_str(&val.as_str());
            }
            Node::If {
                branches,
                else_branch,
            } => {
                let mut matched = false;
                for (cond, body) in branches {
                    if eval_expr(cond, ctx).is_truthy() {
                        eval_nodes(body, ctx, out);
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    eval_nodes(else_branch, ctx, out);
                }
            }
            Node::Range { expr, body } => {
                let items = eval_expr(expr, ctx).as_list();
                for item in items {
                    let mut child = ctx.clone();
                    child.dot = Some(item);
                    eval_nodes(body, &child, out);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum ExprTok {
    Atom(String),
    Str(String),
    Group(Vec<ExprTok>),
}

fn eval_expr(expr: &str, ctx: &TemplateContext) -> Value {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Value::Str(String::new());
    }

    let stages = split_pipes(trimmed);
    let mut piped: Option<Value> = None;
    for stage in stages {
        let tokens = tokenize_expr(&stage);
        piped = Some(eval_tokens(&tokens, ctx, piped));
    }
    piped.unwrap_or_else(|| Value::Str(String::new()))
}

fn split_pipes(input: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut depth = 0usize;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && in_quotes {
            current.push(ch);
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            current.push(ch);
            continue;
        }
        if !in_quotes {
            match ch {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                '|' if depth == 0 => {
                    parts.push(current.trim().to_owned());
                    current.clear();
                    continue;
                }
                _ => {}
            }
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_owned());
    }
    parts
}

const MAX_GROUP_DEPTH: usize = 64;

fn tokenize_expr(input: &str) -> Vec<ExprTok> {
    let chars: Vec<char> = input.chars().collect();
    let mut pos = 0;
    parse_expr_tokens(&chars, &mut pos, false, 0)
}

fn parse_expr_tokens(
    chars: &[char],
    pos: &mut usize,
    stop_rparen: bool,
    depth: usize,
) -> Vec<ExprTok> {
    let mut tokens = Vec::new();
    while *pos < chars.len() {
        while *pos < chars.len() && chars[*pos].is_whitespace() {
            *pos += 1;
        }
        if *pos >= chars.len() {
            break;
        }
        let start_pos = *pos;
        let ch = chars[*pos];
        if ch == ')' {
            *pos += 1;
            if stop_rparen {
                break;
            }
            continue;
        }
        if ch == '(' {
            *pos += 1;
            if depth < MAX_GROUP_DEPTH {
                let group = parse_expr_tokens(chars, pos, true, depth + 1);
                tokens.push(ExprTok::Group(group));
            }
        } else if ch == '"' || ch == '\'' {
            let quote = ch;
            *pos += 1;
            let mut s = String::new();
            while *pos < chars.len() && chars[*pos] != quote {
                if chars[*pos] == '\\' && *pos + 1 < chars.len() {
                    *pos += 1;
                    match chars[*pos] {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        other => s.push(other),
                    }
                } else {
                    s.push(chars[*pos]);
                }
                *pos += 1;
            }
            if *pos < chars.len() && chars[*pos] == quote {
                *pos += 1;
            }
            tokens.push(ExprTok::Str(s));
        } else {
            let mut atom = String::new();
            while *pos < chars.len()
                && !chars[*pos].is_whitespace()
                && chars[*pos] != '('
                && chars[*pos] != ')'
            {
                atom.push(chars[*pos]);
                *pos += 1;
            }
            if !atom.is_empty() {
                tokens.push(ExprTok::Atom(atom));
            }
        }
        if *pos == start_pos {
            *pos += 1;
        }
    }
    tokens
}

fn eval_tokens(tokens: &[ExprTok], ctx: &TemplateContext, piped: Option<Value>) -> Value {
    if tokens.is_empty() {
        return piped.unwrap_or_else(|| Value::Str(String::new()));
    }
    if tokens.len() == 1 && piped.is_none() {
        return eval_single(&tokens[0], ctx);
    }

    let head = match &tokens[0] {
        ExprTok::Atom(name) => name.as_str(),
        other => return eval_single(other, ctx),
    };

    let mut args: Vec<Value> = tokens[1..].iter().map(|t| eval_single(t, ctx)).collect();
    if let Some(extra) = piped {
        args.push(extra);
    }

    match head {
        "and" => {
            if args.is_empty() {
                return Value::Bool(false);
            }
            for arg in &args {
                if !arg.is_truthy() {
                    return Value::Bool(false);
                }
            }
            args.pop().unwrap_or(Value::Bool(true))
        }
        "or" => {
            for arg in args {
                if arg.is_truthy() {
                    return arg;
                }
            }
            Value::Str(String::new())
        }
        "not" => Value::Bool(!args.first().is_some_and(Value::is_truthy)),
        "eq" => {
            if args.len() < 2 {
                return Value::Bool(false);
            }
            let first = args[0].as_str();
            Value::Bool(args[1..].iter().any(|v| v.as_str() == first))
        }
        "ne" => {
            if args.len() < 2 {
                return Value::Bool(false);
            }
            Value::Bool(args[0].as_str() != args[1].as_str())
        }
        "join" => {
            if args.len() >= 2 {
                let items = args[0].as_list();
                let sep = args[1].as_str();
                Value::Str(items.join(&sep))
            } else {
                Value::Str(String::new())
            }
        }
        "re_replace" => {
            if args.len() >= 3 {
                let input = args[0].as_str();
                let pattern = normalize_pattern(&args[1].as_str());
                let replacement = normalize_replacement(&args[2].as_str());
                if let Ok(re) = Regex::new(&pattern) {
                    Value::Str(re.replace_all(&input, replacement.as_str()).into_owned())
                } else {
                    Value::Str(input)
                }
            } else {
                Value::Str(String::new())
            }
        }
        "replace" => {
            if args.len() >= 3 {
                Value::Str(
                    args[0]
                        .as_str()
                        .replace(&args[1].as_str(), &args[2].as_str()),
                )
            } else {
                Value::Str(String::new())
            }
        }
        "tolower" => Value::Str(
            args.first()
                .map(|v| v.as_str().to_lowercase())
                .unwrap_or_default(),
        ),
        "toupper" => Value::Str(
            args.first()
                .map(|v| v.as_str().to_uppercase())
                .unwrap_or_default(),
        ),
        "trim" => Value::Str(
            args.first()
                .map(|v| v.as_str().trim().to_owned())
                .unwrap_or_default(),
        ),
        "urlencode" => Value::Str(
            args.first()
                .map(|v| utf8_percent_encode(&v.as_str(), NON_ALPHANUMERIC).to_string())
                .unwrap_or_default(),
        ),
        "urldecode" => Value::Str(
            args.first()
                .map(|v| {
                    percent_decode_str(&v.as_str())
                        .decode_utf8_lossy()
                        .into_owned()
                })
                .unwrap_or_default(),
        ),
        _ => resolve_atom(head, ctx),
    }
}

fn eval_single(tok: &ExprTok, ctx: &TemplateContext) -> Value {
    match tok {
        ExprTok::Str(s) => Value::Str(s.clone()),
        ExprTok::Group(inner) => eval_tokens(inner, ctx, None),
        ExprTok::Atom(a) => resolve_atom(a, ctx),
    }
}

fn resolve_atom(atom: &str, ctx: &TemplateContext) -> Value {
    if atom == "." {
        return Value::Str(ctx.dot.clone().unwrap_or_default());
    }
    if atom == "true" {
        return Value::Bool(true);
    }
    if atom == "false" {
        return Value::Bool(false);
    }
    if !atom.starts_with('.') {
        return Value::Str(atom.to_owned());
    }

    match atom {
        ".Keywords" => Value::Str(ctx.keywords.clone()),
        ".Query.Keywords" => Value::Str(ctx.raw_keywords.clone()),
        ".Query.IMDBID" => Value::Str(ctx.imdb_id.clone()),
        ".Query.IMDBIDShort" => Value::Str(ctx.imdb_id_short.clone()),
        ".Query.TMDBID" => Value::Str(ctx.tmdb_id.clone()),
        ".Query.TVDBID" => Value::Str(ctx.tvdb_id.clone()),
        ".Query.Season" => Value::Str(ctx.season.clone()),
        ".Query.Ep" => Value::Str(ctx.ep.clone()),
        ".Query.Year" => Value::Str(ctx.year.clone()),
        ".Categories" => Value::List(ctx.categories.clone()),
        ".Today.Year" => Value::Str(Utc::now().year().to_string()),
        _ => {
            if let Some(key) = atom.strip_prefix(".Config.") {
                Value::Str(ctx.config.get(key).cloned().unwrap_or_default())
            } else if let Some(key) = atom.strip_prefix(".Result.") {
                Value::Str(ctx.result.get(key).cloned().unwrap_or_default())
            } else {
                Value::Str(String::new())
            }
        }
    }
}

pub fn normalize_pattern(pattern: &str) -> String {
    pattern.replace("\\p{IsCJKUnifiedIdeographs}", "\\p{Han}")
}

pub fn normalize_replacement(replacement: &str) -> String {
    let mut out = String::with_capacity(replacement.len());
    let chars: Vec<char> = replacement.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
            out.push_str("${");
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                out.push(chars[i]);
                i += 1;
            }
            out.push('}');
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}
