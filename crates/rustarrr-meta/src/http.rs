use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::{Client, Method, StatusCode};
use rustarrr_domain::ExtensionError;
use serde::de::DeserializeOwned;
use url::Url;

use crate::secret::redact_secrets;

pub const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";
pub const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct MetaHttpResponse {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
    pub redacted_url: String,
}

fn is_sensitive_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "x-mal-client-id"
            | "x-auth-token"
    )
}

impl std::fmt::Debug for MetaHttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redacted_headers: Vec<(&str, &str)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                let name = k.as_str();
                if is_sensitive_header(name) {
                    (name, "[REDACTED]")
                } else {
                    (name, v.to_str().unwrap_or("<non-utf8>"))
                }
            })
            .collect();
        f.debug_struct("MetaHttpResponse")
            .field("status", &self.status)
            .field("headers", &redacted_headers)
            .field("body_len", &self.body.len())
            .field("redacted_url", &self.redacted_url)
            .finish()
    }
}

#[derive(Clone)]
pub struct MetaHttpClient {
    client: Client,
}

impl std::fmt::Debug for MetaHttpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetaHttpClient").finish_non_exhaustive()
    }
}

impl MetaHttpClient {
    pub fn new(timeout: Duration) -> Result<Self, ExtensionError> {
        let client = Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .timeout(timeout)
            .build()
            .map_err(|err| ExtensionError::Internal {
                message: format!("http client build failed: {}", err.without_url()),
            })?;
        Ok(Self { client })
    }

    pub async fn request(
        &self,
        method: Method,
        url: &str,
        query: &[(&str, &str)],
        headers: Option<&HeaderMap>,
        json_body: Option<&serde_json::Value>,
        secrets: &[&str],
    ) -> Result<MetaHttpResponse, ExtensionError> {
        let safe_url = redact_url(url);
        let mut req = self.client.request(method, url);
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(hdrs) = headers {
            for (k, v) in hdrs {
                req = req.header(k, v);
            }
        }
        if let Some(body) = json_body {
            req = req.json(body);
        }

        let resp = req
            .send()
            .await
            .map_err(|err| map_reqwest_error(err, &safe_url, secrets))?;
        let status = resp.status().as_u16();
        let resp_headers = resp.headers().clone();
        let body = resp
            .text()
            .await
            .map_err(|err| map_reqwest_error(err, &safe_url, secrets))?;
        Ok(MetaHttpResponse {
            status,
            headers: resp_headers,
            body,
            redacted_url: safe_url,
        })
    }

    pub async fn get_json<T: DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        headers: Option<&HeaderMap>,
        secrets: &[&str],
        context: &str,
    ) -> Result<T, ExtensionError> {
        let resp = self
            .request(Method::GET, url, query, headers, None, secrets)
            .await?;
        check_http_status(&resp, context)?;
        serde_json::from_str(&resp.body).map_err(|err| ExtensionError::Unavailable {
            message: redact_secrets(
                &format!(
                    "failed to decode JSON from {context} ({}): {err}",
                    resp.redacted_url
                ),
                secrets,
            ),
        })
    }

    pub async fn post_json<T: DeserializeOwned>(
        &self,
        url: &str,
        headers: Option<&HeaderMap>,
        body: &serde_json::Value,
        secrets: &[&str],
        context: &str,
    ) -> Result<T, ExtensionError> {
        let resp = self
            .request(Method::POST, url, &[], headers, Some(body), secrets)
            .await?;
        check_http_status(&resp, context)?;
        serde_json::from_str(&resp.body).map_err(|err| ExtensionError::Unavailable {
            message: redact_secrets(
                &format!(
                    "failed to decode JSON from {context} ({}): {err}",
                    resp.redacted_url
                ),
                secrets,
            ),
        })
    }

    pub async fn get_text(
        &self,
        url: &str,
        query: &[(&str, &str)],
        headers: Option<&HeaderMap>,
        secrets: &[&str],
        context: &str,
    ) -> Result<String, ExtensionError> {
        let resp = self
            .request(Method::GET, url, query, headers, None, secrets)
            .await?;
        check_http_status(&resp, context)?;
        Ok(resp.body)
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

pub fn check_http_status(resp: &MetaHttpResponse, context: &str) -> Result<(), ExtensionError> {
    match StatusCode::from_u16(resp.status) {
        Ok(code) if code.is_success() => Ok(()),
        Ok(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => Err(ExtensionError::Unauthorized {
            message: format!(
                "HTTP {} from {context} ({})",
                resp.status, resp.redacted_url
            ),
        }),
        Ok(StatusCode::NOT_FOUND) => Err(ExtensionError::NotFound {
            message: format!("HTTP 404 from {context} ({})", resp.redacted_url),
        }),
        Ok(StatusCode::TOO_MANY_REQUESTS) => Err(ExtensionError::RateLimited {
            message: format!("HTTP 429 from {context} ({})", resp.redacted_url),
            retry_after_secs: parse_retry_after(&resp.headers),
        }),
        _ => Err(ExtensionError::Unavailable {
            message: format!(
                "HTTP {} from {context} ({})",
                resp.status, resp.redacted_url
            ),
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

pub fn map_reqwest_error(err: reqwest::Error, safe_url: &str, secrets: &[&str]) -> ExtensionError {
    let is_timeout = err.is_timeout();
    let sanitized = redact_secrets(&err.without_url().to_string(), secrets);
    if is_timeout {
        ExtensionError::Unavailable {
            message: format!("request to {safe_url} timed out: {sanitized}"),
        }
    } else {
        ExtensionError::Unavailable {
            message: format!("http request to {safe_url} failed: {sanitized}"),
        }
    }
}

pub fn trim_trailing_slash(base: &str) -> String {
    base.trim().trim_end_matches('/').to_owned()
}
