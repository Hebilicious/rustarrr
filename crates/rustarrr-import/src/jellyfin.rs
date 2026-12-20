use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::{Client, StatusCode};
use rustarrr_domain::{ExtensionError, MediaServer};
use rustarrr_store::Store;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::ImportResult;

const MAX_SAME_ORIGIN_REDIRECTS: usize = 3;

#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JellyfinUpdateType {
    Created,
    Modified,
    Deleted,
}

#[derive(Debug, Clone)]
pub struct JellyfinConfig {
    pub id: String,
    pub base_url: String,
    pub api_key: SecretString,
    pub timeout: Duration,
    pub path_prefix_map: Option<(String, String)>,
}

impl JellyfinConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            id: "jellyfin".to_owned(),
            base_url: base_url.into(),
            api_key: SecretString::new(api_key),
            timeout: Duration::from_secs(15),
            path_prefix_map: None,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn with_path_prefix_map(
        mut self,
        local_prefix: impl Into<String>,
        remote_prefix: impl Into<String>,
    ) -> Self {
        self.path_prefix_map = Some((local_prefix.into(), remote_prefix.into()));
        self
    }
}

#[derive(Clone)]
pub struct JellyfinClient {
    id: String,
    base_url: Url,
    api_key: SecretString,
    path_prefix_map: Option<(String, String)>,
    http: Client,
}

impl fmt::Debug for JellyfinClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JellyfinClient")
            .field("id", &self.id)
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &self.api_key)
            .field("path_prefix_map", &self.path_prefix_map)
            .finish()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct MediaUpdateRequest<'a> {
    updates: Vec<MediaUpdateEntry<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "PascalCase")]
struct MediaUpdateEntry<'a> {
    path: &'a str,
    update_type: JellyfinUpdateType,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ItemsResponse {
    #[serde(default)]
    items: Vec<JellyfinItemDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct JellyfinItemDto {
    id: String,
    path: Option<String>,
}

fn validate_base_url(raw: &str) -> Result<Url, ExtensionError> {
    let mut parsed = Url::parse(raw.trim()).map_err(|err| ExtensionError::InvalidInput {
        message: format!("invalid jellyfin base url: {err}"),
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(ExtensionError::InvalidInput {
                message: format!("unsupported jellyfin url scheme `{scheme}`"),
            });
        }
    }
    if parsed.host_str().is_none() {
        return Err(ExtensionError::InvalidInput {
            message: "jellyfin base url missing host".to_owned(),
        });
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ExtensionError::InvalidInput {
            message: "jellyfin base url must not embed credentials".to_owned(),
        });
    }
    if !parsed.path().ends_with('/') {
        let mut path = parsed.path().to_owned();
        path.push('/');
        parsed.set_path(&path);
    }
    Ok(parsed)
}

fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn same_origin_redirect_policy(base: Url) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_SAME_ORIGIN_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if is_same_origin(&base, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("blocked cross-origin redirect from jellyfin server")
        }
    })
}

fn parse_retry_after(headers: &HeaderMap) -> Option<u64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(secs);
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(raw) {
        let delta = dt
            .with_timezone(&chrono::Utc)
            .signed_duration_since(chrono::Utc::now());
        return u64::try_from(delta.num_seconds().max(0)).ok();
    }
    None
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_owned()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

fn validate_item_id(item_id: &str) -> Result<&str, ExtensionError> {
    let trimmed = item_id.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return Err(ExtensionError::InvalidInput {
            message: "invalid jellyfin item id".to_owned(),
        });
    }
    Ok(trimmed)
}

impl JellyfinClient {
    pub fn new(config: JellyfinConfig) -> Result<Self, ExtensionError> {
        if config.api_key.expose().trim().is_empty() {
            return Err(ExtensionError::InvalidInput {
                message: "jellyfin api key cannot be empty".to_owned(),
            });
        }
        let base_url = validate_base_url(&config.base_url)?;
        let mut default_headers = HeaderMap::new();
        let token_header = HeaderValue::from_str(config.api_key.expose()).map_err(|_| {
            ExtensionError::InvalidInput {
                message: "jellyfin api key contains invalid header characters".to_owned(),
            }
        })?;
        default_headers.insert("X-Emby-Token", token_header);

        let http = Client::builder()
            .timeout(config.timeout)
            .default_headers(default_headers)
            .redirect(same_origin_redirect_policy(base_url.clone()))
            .build()
            .map_err(|err| ExtensionError::Internal {
                message: redact_secret(&err.without_url().to_string(), config.api_key.expose()),
            })?;

        Ok(Self {
            id: config.id,
            base_url,
            api_key: config.api_key,
            path_prefix_map: config.path_prefix_map,
            http,
        })
    }

    fn map_path(&self, local_path: &str) -> String {
        if let Some((local_prefix, remote_prefix)) = &self.path_prefix_map
            && let Some(rest) = local_path.strip_prefix(local_prefix)
        {
            return format!("{remote_prefix}{rest}");
        }
        local_path.to_owned()
    }

    fn endpoint(&self, relative: &str) -> Result<Url, ExtensionError> {
        let trimmed = relative.trim_start_matches('/');
        if trimmed.contains("://") || trimmed.starts_with("//") {
            return Err(ExtensionError::InvalidInput {
                message: "cross-origin path rejected".to_owned(),
            });
        }
        let joined = self
            .base_url
            .join(trimmed)
            .map_err(|err| ExtensionError::InvalidInput {
                message: format!("invalid jellyfin endpoint: {err}"),
            })?;
        if !is_same_origin(&self.base_url, &joined) {
            return Err(ExtensionError::InvalidInput {
                message: "endpoint violates same-origin policy".to_owned(),
            });
        }
        Ok(joined)
    }

    fn sanitize_error(&self, err: reqwest::Error) -> ExtensionError {
        let is_timeout = err.is_timeout();
        let cleaned = redact_secret(&err.without_url().to_string(), self.api_key.expose());
        if is_timeout {
            ExtensionError::Unavailable {
                message: format!("jellyfin request timed out: {cleaned}"),
            }
        } else {
            ExtensionError::Unavailable {
                message: format!("jellyfin request failed: {cleaned}"),
            }
        }
    }

    fn map_status(&self, status: StatusCode, headers: &HeaderMap, op: &str) -> ExtensionError {
        match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ExtensionError::Unauthorized {
                message: format!("jellyfin {op} rejected with HTTP {}", status.as_u16()),
            },
            StatusCode::NOT_FOUND => ExtensionError::NotFound {
                message: format!("jellyfin {op} returned HTTP 404"),
            },
            StatusCode::TOO_MANY_REQUESTS => ExtensionError::RateLimited {
                message: format!("jellyfin {op} rate limited"),
                retry_after_secs: parse_retry_after(headers),
            },
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                ExtensionError::InvalidInput {
                    message: format!("jellyfin {op} rejected with HTTP {}", status.as_u16()),
                }
            }
            _ => ExtensionError::Unavailable {
                message: format!("jellyfin {op} failed with HTTP {}", status.as_u16()),
            },
        }
    }

    pub async fn notify_path_updated(
        &self,
        path: &str,
        update_type: JellyfinUpdateType,
    ) -> Result<(), ExtensionError> {
        let mapped = self.map_path(path);
        let url = self.endpoint("Library/Media/Updated")?;
        let body = MediaUpdateRequest {
            updates: vec![MediaUpdateEntry {
                path: &mapped,
                update_type,
            }],
        };
        let resp = self
            .http
            .post(url)
            .json(&body)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;

        if resp.status().is_success() {
            Ok(())
        } else {
            Err(self.map_status(resp.status(), resp.headers(), "targeted path update"))
        }
    }

    pub async fn find_item_by_path(&self, path: &str) -> Result<Option<String>, ExtensionError> {
        let mapped = self.map_path(path);
        let url = self.endpoint("Items")?;
        let resp = self
            .http
            .get(url)
            .query(&[
                ("Recursive", "true"),
                ("Fields", "Path"),
                ("Path", mapped.as_str()),
            ])
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;

        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(self.map_status(resp.status(), resp.headers(), "item lookup"));
        }

        let payload: ItemsResponse = resp.json().await.map_err(|err| self.sanitize_error(err))?;
        let found = payload
            .items
            .into_iter()
            .find(|item| item.path.as_deref() == Some(mapped.as_str()))
            .map(|item| item.id);
        Ok(found)
    }

    pub async fn sync_media_file_item_id(
        &self,
        store: &Store,
        media_file_id: &str,
        path: &str,
    ) -> ImportResult<Option<String>> {
        let item_id = self.find_item_by_path(path).await?;
        if let Some(ref id) = item_id {
            store
                .update_media_file_jellyfin_id(media_file_id, Some(id))
                .await?;
        }
        Ok(item_id)
    }
}

#[async_trait]
impl MediaServer for JellyfinClient {
    fn id(&self) -> &str {
        &self.id
    }

    async fn rescan_path(&self, path: &str) -> Result<(), ExtensionError> {
        self.notify_path_updated(path, JellyfinUpdateType::Created)
            .await
    }

    async fn lookup_by_path(&self, path: &str) -> Result<Option<String>, ExtensionError> {
        self.find_item_by_path(path).await
    }

    async fn delete_item(&self, item_id: &str) -> Result<(), ExtensionError> {
        let valid_id = validate_item_id(item_id)?;
        let url = self.endpoint(&format!("Items/{valid_id}"))?;
        let resp = self
            .http
            .delete(url)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;

        if resp.status().is_success() || resp.status() == StatusCode::NOT_FOUND {
            Ok(())
        } else {
            Err(self.map_status(resp.status(), resp.headers(), "delete item"))
        }
    }
}
