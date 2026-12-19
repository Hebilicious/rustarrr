use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDateTime, TimeZone, Utc};
use indexmap::IndexMap;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{
    COOKIE, HeaderMap, HeaderName, HeaderValue, LOCATION, RETRY_AFTER, USER_AGENT,
};
use reqwest::{Client, Method, StatusCode, redirect::Policy};
use rustarrr_domain::ExtensionError;
use url::Url;

pub const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedDownload {
    Magnet(String),
    TorrentBytes(Vec<u8>),
    RedirectedUrl(String),
}

#[derive(Clone)]
pub struct HttpClient {
    client: Client,
    no_redirect_client: Client,
    cookie_jar: Arc<Jar>,
}

impl HttpClient {
    pub fn new(timeout: Duration) -> Result<Self, ExtensionError> {
        let cookie_jar = Arc::new(Jar::default());
        let client = Client::builder()
            .cookie_provider(Arc::clone(&cookie_jar))
            .user_agent(DEFAULT_USER_AGENT)
            .timeout(timeout)
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!("http client build failed: {}", e.without_url()),
            })?;

        let no_redirect_client = Client::builder()
            .cookie_provider(Arc::clone(&cookie_jar))
            .user_agent(DEFAULT_USER_AGENT)
            .redirect(Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!("no-redirect http client build failed: {}", e.without_url()),
            })?;

        Ok(Self {
            client,
            no_redirect_client,
            cookie_jar,
        })
    }

    pub fn cookies_for_url(&self, url: &str) -> Option<String> {
        let parsed = Url::parse(url).ok()?;
        let val = self.cookie_jar.cookies(&parsed)?;
        val.to_str().ok().map(str::to_owned)
    }

    pub fn raw(&self) -> &Client {
        &self.client
    }

    pub async fn request(
        &self,
        method: Method,
        url: &str,
        headers: Option<&HeaderMap>,
        body: Option<String>,
        follow_redirects: bool,
    ) -> Result<HttpResponse, ExtensionError> {
        let http = if follow_redirects {
            &self.client
        } else {
            &self.no_redirect_client
        };
        let mut req = http.request(method, url);
        if let Some(hdrs) = headers {
            for (k, v) in hdrs {
                req = req.header(k, v);
            }
        }
        if let Some(payload) = body {
            req = req.body(payload);
        }
        let resp = req.send().await.map_err(map_reqwest_error)?;
        let status = resp.status().as_u16();
        let resp_headers = resp.headers().clone();
        let final_url = resp.url().to_string();
        let text = resp.text().await.map_err(map_reqwest_error)?;
        Ok(HttpResponse {
            status,
            headers: resp_headers,
            body: text,
            url: final_url,
        })
    }

    pub async fn post_form(
        &self,
        url: &str,
        headers: Option<&HeaderMap>,
        form: &[(String, String)],
    ) -> Result<HttpResponse, ExtensionError> {
        let mut req = self.client.post(url).form(form);
        if let Some(hdrs) = headers {
            for (k, v) in hdrs {
                req = req.header(k, v);
            }
        }
        let resp = req.send().await.map_err(map_reqwest_error)?;
        let status = resp.status().as_u16();
        let resp_headers = resp.headers().clone();
        let final_url = resp.url().to_string();
        let text = resp.text().await.map_err(map_reqwest_error)?;
        Ok(HttpResponse {
            status,
            headers: resp_headers,
            body: text,
            url: final_url,
        })
    }

    // Torznab /download endpoints commonly return 301/302 with Location: magnet:...;
    // reqwest rejects non-HTTP redirect schemes, so we step redirects manually.
    pub async fn resolve_download_url(
        &self,
        url: &str,
        extra_headers: Option<&HeaderMap>,
    ) -> Result<ResolvedDownload, ExtensionError> {
        if is_magnet_uri(url) {
            return Ok(ResolvedDownload::Magnet(url.to_owned()));
        }

        let mut current = url.to_owned();
        for _ in 0..8 {
            let mut req = self.no_redirect_client.get(&current);
            if let Some(hdrs) = extra_headers {
                for (k, v) in hdrs {
                    req = req.header(k, v);
                }
            }
            let resp = req.send().await.map_err(map_reqwest_error)?;
            let status = resp.status();
            if status.is_redirection() {
                let location = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| ExtensionError::Unavailable {
                        message: format!(
                            "HTTP {} redirect missing Location header",
                            status.as_u16()
                        ),
                    })?;
                if is_magnet_uri(location) {
                    return Ok(ResolvedDownload::Magnet(location.to_owned()));
                }
                current = resolve_relative_url(&current, location)?;
                continue;
            }
            let safe_target = redact_url(&current);
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(ExtensionError::RateLimited {
                    message: format!("HTTP 429 downloading {safe_target}"),
                    retry_after_secs: parse_retry_after(resp.headers()),
                });
            }
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Err(ExtensionError::Unauthorized {
                    message: format!("HTTP {} downloading {safe_target}", status.as_u16()),
                });
            }
            if !status.is_success() {
                return Err(ExtensionError::Unavailable {
                    message: format!("HTTP {} downloading {safe_target}", status.as_u16()),
                });
            }
            let bytes = resp.bytes().await.map_err(map_reqwest_error)?;
            return Ok(ResolvedDownload::TorrentBytes(bytes.to_vec()));
        }

        Ok(ResolvedDownload::RedirectedUrl(current))
    }
}

pub fn redact_url(raw: &str) -> String {
    let Ok(mut parsed) = Url::parse(raw) else {
        return "<invalid-url>".to_owned();
    };
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.set_fragment(None);
    parsed.to_string()
}

pub fn build_header_map(pairs: &[(String, String)]) -> Result<HeaderMap, ExtensionError> {
    let mut map = HeaderMap::new();
    for (k, v) in pairs {
        let name =
            HeaderName::from_bytes(k.as_bytes()).map_err(|e| ExtensionError::InvalidInput {
                message: format!("invalid header name '{k}': {e}"),
            })?;
        let value = HeaderValue::from_str(v).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid header value for '{k}': {e}"),
        })?;
        map.insert(name, value);
    }
    Ok(map)
}

pub fn merge_cookie_headers(existing: Option<&str>, overlay: &str) -> String {
    let mut cookies: IndexMap<String, String> = IndexMap::new();
    for source in existing.into_iter().chain(std::iter::once(overlay)) {
        for pair in source.split(';') {
            let trimmed = pair.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((name, value)) = trimmed.split_once('=') {
                let key = name.trim();
                if !key.is_empty() {
                    cookies.insert(key.to_owned(), value.trim().to_owned());
                }
            }
        }
    }
    cookies
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn with_clearance_headers(
    base: Option<&HeaderMap>,
    cookie: &str,
    user_agent: &str,
) -> Result<HeaderMap, ExtensionError> {
    let mut map = base.cloned().unwrap_or_default();
    if !cookie.is_empty() {
        let existing = map
            .get_all(COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect::<Vec<_>>()
            .join("; ");
        let merged = if existing.is_empty() {
            cookie.to_owned()
        } else {
            merge_cookie_headers(Some(&existing), cookie)
        };
        let val = HeaderValue::from_str(&merged).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid clearance cookie header: {e}"),
        })?;
        map.insert(COOKIE, val);
    }
    if !user_agent.is_empty() {
        let val = HeaderValue::from_str(user_agent).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid clearance user-agent: {e}"),
        })?;
        map.insert(USER_AGENT, val);
    }
    Ok(map)
}

pub fn encode_form_pairs(pairs: &[(String, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

pub fn check_http_status(resp: &HttpResponse, context: &str) -> Result<(), ExtensionError> {
    match resp.status {
        200..=299 => Ok(()),
        401 => Err(ExtensionError::Unauthorized {
            message: format!("HTTP 401 from {context}"),
        }),
        403 => Err(ExtensionError::Unauthorized {
            message: format!("HTTP 403 from {context}"),
        }),
        404 => Err(ExtensionError::NotFound {
            message: format!("HTTP 404 from {context}"),
        }),
        429 => Err(ExtensionError::RateLimited {
            message: format!("HTTP 429 from {context}"),
            retry_after_secs: parse_retry_after(&resp.headers),
        }),
        code => Err(ExtensionError::Unavailable {
            message: format!("HTTP {code} from {context}"),
        }),
    }
}

pub fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        let delta = dt.with_timezone(&Utc).signed_duration_since(Utc::now());
        return u64::try_from(delta.num_seconds().max(0)).ok();
    }
    None
}

pub fn map_reqwest_error(err: reqwest::Error) -> ExtensionError {
    let is_timeout = err.is_timeout();
    let sanitized = err.without_url();
    if is_timeout {
        ExtensionError::Unavailable {
            message: format!("request timed out: {sanitized}"),
        }
    } else {
        ExtensionError::Unavailable {
            message: format!("http request failed: {sanitized}"),
        }
    }
}

pub fn is_magnet_uri(value: &str) -> bool {
    value.trim().to_ascii_lowercase().starts_with("magnet:")
}

pub fn magnet_from_infohash(info_hash: &str, title: Option<&str>) -> String {
    let clean = info_hash.trim();
    let mut uri = format!("magnet:?xt=urn:btih:{clean}");
    if let Some(name) = title.map(str::trim).filter(|s| !s.is_empty()) {
        let encoded = utf8_percent_encode(name, NON_ALPHANUMERIC);
        uri.push_str("&dn=");
        uri.push_str(&encoded.to_string());
    }
    uri
}

pub fn extract_infohash_from_magnet(magnet: &str) -> Option<String> {
    let lower = magnet.to_ascii_lowercase();
    let marker = "xt=urn:btih:";
    let start = lower.find(marker)? + marker.len();
    let rest = &magnet[start..];
    let hash = rest.split('&').next()?.trim();
    if hash.len() == 40 || hash.len() == 32 {
        Some(hash.to_ascii_lowercase())
    } else {
        None
    }
}

pub fn resolve_relative_url(base: &str, path: &str) -> Result<String, ExtensionError> {
    let trimmed = path.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") || is_magnet_uri(trimmed) {
        return Ok(trimmed.to_owned());
    }
    let base_url = Url::parse(base).map_err(|e| ExtensionError::InvalidInput {
        message: format!("invalid base url '{}': {e}", redact_url(base)),
    })?;
    base_url
        .join(trimmed)
        .map(|u| u.to_string())
        .map_err(|e| ExtensionError::InvalidInput {
            message: format!(
                "failed to resolve '{}' against '{}': {e}",
                redact_url(trimmed),
                redact_url(base)
            ),
        })
}

pub fn parse_size_bytes(input: &str) -> Option<u64> {
    let cleaned = input.trim().replace(',', "");
    if cleaned.is_empty() {
        return None;
    }
    if let Ok(bytes) = cleaned.parse::<u64>() {
        return Some(bytes);
    }

    let mut num_end = 0;
    for (idx, ch) in cleaned.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let value: f64 = cleaned[..num_end].parse().ok()?;
    let unit = cleaned[num_end..].trim().to_ascii_lowercase();
    let multiplier: f64 = match unit.as_str() {
        "" | "b" | "bytes" => 1.0,
        "kb" | "k" => 1_000.0,
        "kib" => 1_024.0,
        "mb" | "m" => 1_000_000.0,
        "mib" => 1_048_576.0,
        "gb" | "g" => 1_000_000_000.0,
        "gib" => 1_073_741_824.0,
        "tb" | "t" => 1_000_000_000_000.0,
        "tib" => 1_099_511_627_776.0,
        _ => return None,
    };
    if value < 0.0 || !value.is_finite() {
        return None;
    }
    Some((value * multiplier).round() as u64)
}

pub fn parse_flexible_date(input: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "now" || lower == "today" || lower == "just now" {
        return Some(now);
    }
    if lower == "yesterday" {
        return Some(now - ChronoDuration::days(1));
    }

    if let Ok(ts) = trimmed.parse::<i64>() {
        if ts > 1_000_000_000_000 {
            return DateTime::from_timestamp_millis(ts);
        }
        if ts > 0 {
            return DateTime::from_timestamp(ts, 0);
        }
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }

    for fmt in [
        "%Y-%m-%d %H:%M:%S %z",
        "%Y-%m-%d %H:%M %z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%d/%m/%Y %H:%M:%S %z",
        "%a, %d %b %Y %H:%M:%S %z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }

    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M:%S",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%d",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(Utc.from_utc_datetime(&ndt));
        }
    }

    parse_relative_time(&lower, now)
}

pub fn parse_relative_time(lower: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if lower.contains("last month") {
        return Some(now - ChronoDuration::days(30));
    }
    if lower.contains("last year") {
        return Some(now - ChronoDuration::days(365));
    }
    if lower.contains("last week") {
        return Some(now - ChronoDuration::days(7));
    }

    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for window in tokens.windows(2) {
        let count_str = window[0].trim_end_matches('+');
        let Ok(count) = count_str.parse::<i64>() else {
            continue;
        };
        let unit = window[1].trim_end_matches(|c: char| !c.is_ascii_alphabetic());
        let delta = match unit {
            "s" | "sec" | "secs" | "second" | "seconds" => ChronoDuration::seconds(count),
            "m" | "min" | "mins" | "minute" | "minutes" => ChronoDuration::minutes(count),
            "h" | "hr" | "hrs" | "hour" | "hours" => ChronoDuration::hours(count),
            "d" | "day" | "days" => ChronoDuration::days(count),
            "w" | "wk" | "wks" | "week" | "weeks" => ChronoDuration::weeks(count),
            "mo" | "mon" | "mons" | "month" | "months" => ChronoDuration::days(count * 30),
            "y" | "yr" | "yrs" | "year" | "years" => ChronoDuration::days(count * 365),
            _ => continue,
        };
        return Some(now - delta);
    }
    None
}
