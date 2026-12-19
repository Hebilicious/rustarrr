use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use fancy_regex::Regex;
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

use crate::cardigann::schema::FilterBlock;
use crate::cardigann::template::{
    TemplateContext, normalize_pattern, normalize_replacement, render_template,
};
use crate::http::parse_flexible_date;

pub fn apply_filters(
    initial: String,
    filters: &[FilterBlock],
    ctx: &TemplateContext,
    now: DateTime<Utc>,
) -> String {
    let mut value = initial;
    for filter in filters {
        let args: Vec<String> = filter
            .args
            .as_ref()
            .map(|a| {
                a.as_strings()
                    .into_iter()
                    .map(|s| render_template(&s, ctx))
                    .collect()
            })
            .unwrap_or_default();
        value = apply_single_filter(value, &filter.name, &args, now);
    }
    value
}

fn apply_single_filter(value: String, name: &str, args: &[String], now: DateTime<Utc>) -> String {
    match name.to_ascii_lowercase().as_str() {
        "re_replace" => {
            if args.len() >= 2 {
                let pat = normalize_pattern(&args[0]);
                let rep = normalize_replacement(&args[1]);
                if let Ok(re) = Regex::new(&pat) {
                    return re.replace_all(&value, rep.as_str()).into_owned();
                }
            }
            value
        }
        "regexp" => {
            let Some(raw_pat) = args.first() else {
                return value;
            };
            let pat = normalize_pattern(raw_pat);
            let Ok(re) = Regex::new(&pat) else {
                return String::new();
            };
            match re.captures(&value) {
                Ok(Some(caps)) => {
                    if caps.len() > 1 {
                        caps.get(1)
                            .or_else(|| caps.get(0))
                            .map(|m| m.as_str().to_owned())
                            .unwrap_or_default()
                    } else {
                        caps.get(0)
                            .map(|m| m.as_str().to_owned())
                            .unwrap_or_default()
                    }
                }
                _ => String::new(),
            }
        }
        "replace" => {
            if args.len() >= 2 {
                value.replace(&args[0], &args[1])
            } else {
                value
            }
        }
        "split" => {
            if args.len() >= 2 {
                let sep = &args[0];
                let parts: Vec<&str> = value.split(sep.as_str()).collect();
                if let Ok(idx) = args[1].parse::<isize>() {
                    let resolved = if idx < 0 {
                        (parts.len() as isize + idx) as usize
                    } else {
                        idx as usize
                    };
                    return parts.get(resolved).copied().unwrap_or("").to_owned();
                }
            }
            value
        }
        "trim" => {
            if let Some(chars) = args.first() {
                let pat: Vec<char> = chars.chars().collect();
                value.trim_matches(pat.as_slice()).to_owned()
            } else {
                value.trim().to_owned()
            }
        }
        "tolower" => value.to_lowercase(),
        "toupper" => value.to_uppercase(),
        "append" => {
            if let Some(suffix) = args.first() {
                format!("{value}{suffix}")
            } else {
                value
            }
        }
        "prepend" => {
            if let Some(prefix) = args.first() {
                format!("{prefix}{value}")
            } else {
                value
            }
        }
        "urldecode" => percent_decode_str(&value).decode_utf8_lossy().into_owned(),
        "urlencode" => utf8_percent_encode(&value, NON_ALPHANUMERIC).to_string(),
        "htmldecode" => decode_html_entities(&value),
        "htmlencode" => value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;"),
        "base64decode" => STANDARD
            .decode(value.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or(value),
        "base64encode" => STANDARD.encode(value.as_bytes()),
        "querystring" => {
            let Some(param) = args.first() else {
                return String::new();
            };
            let parsed = Url::parse(&value)
                .or_else(|_| Url::parse(&format!("https://placeholder.invalid/{value}")));
            if let Ok(url) = parsed {
                for (k, v) in url.query_pairs() {
                    if k == param.as_str() {
                        return v.into_owned();
                    }
                }
            }
            String::new()
        }
        "dateparse" | "timeparse" => {
            if let Some(fmt) = args.first()
                && let Some(dt) = parse_cardigann_date(&value, fmt)
            {
                return dt.to_rfc3339();
            }
            parse_flexible_date(&value, now)
                .map(|dt| dt.to_rfc3339())
                .unwrap_or(value)
        }
        "timeago" | "reltime" | "fuzzytime" => parse_flexible_date(&value, now)
            .map(|dt| dt.to_rfc3339())
            .unwrap_or(value),
        "validfilename" => value
            .chars()
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                _ => c,
            })
            .collect(),
        "diacritics" => value,
        "jsonjoinarray" => {
            let sep = args.first().map(String::as_str).unwrap_or(" ");
            if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(&value) {
                arr.into_iter()
                    .filter_map(|v| match v {
                        serde_json::Value::String(s) => Some(s),
                        serde_json::Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join(sep)
            } else {
                value
            }
        }
        "validate" => {
            let allowed: Vec<&str> = args
                .first()
                .map(|s| s.split(',').map(str::trim).collect())
                .unwrap_or_default();
            if allowed.is_empty() {
                return value;
            }
            value
                .split_whitespace()
                .filter(|w| allowed.iter().any(|a| a.eq_ignore_ascii_case(w)))
                .collect::<Vec<_>>()
                .join(" ")
        }
        "andmatch" | "strdump" | "hexdump" => value,
        _ => value,
    }
}

pub fn matches_andmatch(title: &str, keywords: &str, threshold_pct: Option<usize>) -> bool {
    let query_words: Vec<String> = keywords
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_ascii_lowercase())
        .collect();
    if query_words.is_empty() {
        return true;
    }
    let title_lower = title.to_ascii_lowercase();
    let matched = query_words
        .iter()
        .filter(|w| title_lower.contains(w.as_str()))
        .count();
    let pct = threshold_pct.unwrap_or(100);
    matched * 100 >= query_words.len() * pct
}

fn parse_cardigann_date(input: &str, cardigann_fmt: &str) -> Option<DateTime<Utc>> {
    let trimmed = input.trim();
    let chrono_fmt = translate_cardigann_date_format(cardigann_fmt);
    if let Ok(dt) = DateTime::parse_from_str(trimmed, &chrono_fmt) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, &chrono_fmt) {
        return Some(Utc.from_utc_datetime(&ndt));
    }
    None
}

// Cardigann v11/v12 definitions use .NET/Java date tokens (yyyy, MM, dd, HH, mm, ss, zzz).
fn translate_cardigann_date_format(fmt: &str) -> String {
    let mut out = String::with_capacity(fmt.len() + 8);
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &fmt[i..];
        if rest.starts_with("yyyy") {
            out.push_str("%Y");
            i += 4;
        } else if rest.starts_with("yy") {
            out.push_str("%y");
            i += 2;
        } else if rest.starts_with("MMMM") {
            out.push_str("%B");
            i += 4;
        } else if rest.starts_with("MMM") {
            out.push_str("%b");
            i += 3;
        } else if rest.starts_with("MM") {
            out.push_str("%m");
            i += 2;
        } else if rest.starts_with("dd") {
            out.push_str("%d");
            i += 2;
        } else if rest.starts_with("HH") {
            out.push_str("%H");
            i += 2;
        } else if rest.starts_with("hh") {
            out.push_str("%I");
            i += 2;
        } else if rest.starts_with("mm") {
            out.push_str("%M");
            i += 2;
        } else if rest.starts_with("ss") {
            out.push_str("%S");
            i += 2;
        } else if rest.starts_with("zzz") {
            out.push_str("%:z");
            i += 3;
        } else if rest.starts_with("zz") {
            out.push_str("%#z");
            i += 2;
        } else if rest.starts_with("tt") {
            out.push_str("%p");
            i += 2;
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}
