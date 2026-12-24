use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState, ExtensionError,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

use crate::error::DownloadFailureCause;
use crate::http::{
    SecretString, build_media_redirect_policy, download_to_path_atomic, join_same_origin,
    magnet_from_infohash, normalize_infohash_hex, parse_retry_after, progress_bps, redact_url,
    sanitize_reqwest_error, validate_http_base_url,
};
use crate::payload::{
    DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, PayloadExpectation, PayloadRejection, TorrentFileEntry,
    inspect_torrent_bytes, inspect_torrent_files,
};

pub const DEFAULT_REAL_DEBRID_BASE_URL: &str = "https://api.real-debrid.com/rest/1.0";
const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";

#[derive(Clone)]
pub struct RealDebridConfig {
    pub id: String,
    pub base_url: String,
    pub api_token: SecretString,
    pub download_dir: PathBuf,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub read_idle_timeout: Duration,
    pub allow_insecure_http_for_tests: bool,
    pub max_magnet_conversion_polls: u32,
    pub min_video_bytes_for_large_pack: u64,
}

impl RealDebridConfig {
    pub fn new(api_token: impl Into<String>, download_dir: impl Into<PathBuf>) -> Self {
        Self {
            id: "real_debrid".to_owned(),
            base_url: DEFAULT_REAL_DEBRID_BASE_URL.to_owned(),
            api_token: SecretString::new(api_token),
            download_dir: download_dir.into(),
            timeout: Duration::from_secs(60),
            connect_timeout: Duration::from_secs(30),
            read_idle_timeout: Duration::from_secs(60),
            allow_insecure_http_for_tests: false,
            max_magnet_conversion_polls: 10,
            min_video_bytes_for_large_pack: DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_max_magnet_conversion_polls(mut self, polls: u32) -> Self {
        self.max_magnet_conversion_polls = polls;
        self
    }

    pub fn with_allow_insecure_http_for_tests(mut self, allow: bool) -> Self {
        self.allow_insecure_http_for_tests = allow;
        self
    }
}

impl fmt::Debug for RealDebridConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealDebridConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("api_token", &self.api_token)
            .field("download_dir", &self.download_dir)
            .field("timeout", &self.timeout)
            .field("connect_timeout", &self.connect_timeout)
            .field("read_idle_timeout", &self.read_idle_timeout)
            .field(
                "allow_insecure_http_for_tests",
                &self.allow_insecure_http_for_tests,
            )
            .field(
                "max_magnet_conversion_polls",
                &self.max_magnet_conversion_polls,
            )
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RdAddTorrentResponse {
    pub id: String,
    #[serde(default)]
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RdTorrentFile {
    pub id: u64,
    pub path: String,
    pub bytes: u64,
    #[serde(default)]
    pub selected: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RdTorrentInfo {
    pub id: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub files: Vec<RdTorrentFile>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub error_code: Option<i32>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RdUnrestrictedLink {
    #[serde(default)]
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub filesize: u64,
    pub download: String,
}

impl fmt::Debug for RdUnrestrictedLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RdUnrestrictedLink")
            .field("id", &self.id)
            .field("filename", &self.filename)
            .field("filesize", &self.filesize)
            .field("download", &"[REDACTED]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RdCachedVariantInfo {
    pub cached: bool,
    pub total_bytes: u64,
    pub primary_filename: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdInstantAvailabilityResult {
    Available(BTreeMap<String, RdCachedVariantInfo>),
    EndpointDisabled,
}

#[derive(Debug, Deserialize)]
struct RdApiErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RdTorrentPhase {
    MagnetConversion,
    WaitingFilesSelection,
    Caching { progress_bps: u16 },
    ReadyToDownload { links: Vec<String> },
    Failed(DownloadFailureCause),
}

pub fn classify_rd_info(info: &RdTorrentInfo) -> RdTorrentPhase {
    let status = info.status.trim().to_ascii_lowercase();
    let error_text = info.error.as_deref().unwrap_or_default();

    if status == "virus" {
        return RdTorrentPhase::Failed(DownloadFailureCause::ClientError {
            detail: if error_text.is_empty() {
                "real-debrid torrent flagged as virus".to_owned()
            } else {
                format!("real-debrid torrent flagged as virus: {error_text}")
            },
        });
    }

    if is_infringing_signal(None, info.error_code, Some(&status), Some(error_text)) {
        return RdTorrentPhase::Failed(DownloadFailureCause::Infringing {
            code: info.error_code,
            detail: if error_text.is_empty() {
                format!("real-debrid torrent status `{status}`")
            } else {
                format!("real-debrid torrent status `{status}`: {error_text}")
            },
        });
    }

    match status.as_str() {
        "magnet_conversion" => RdTorrentPhase::MagnetConversion,
        "magnet_error" => RdTorrentPhase::Failed(DownloadFailureCause::MagnetConversionStalled {
            detail: if error_text.is_empty() {
                "real-debrid reported magnet_error".to_owned()
            } else {
                format!("real-debrid magnet_error: {error_text}")
            },
        }),
        "waiting_files_selection" => RdTorrentPhase::WaitingFilesSelection,
        "queued" | "downloading" | "compressing" | "uploading" => {
            let pct = if info.progress.is_finite() {
                info.progress.clamp(0.0, 100.0)
            } else {
                0.0
            };
            RdTorrentPhase::Caching {
                progress_bps: (pct * 100.0).round() as u16,
            }
        }
        "downloaded" => RdTorrentPhase::ReadyToDownload {
            links: info.links.clone(),
        },
        other => RdTorrentPhase::Failed(DownloadFailureCause::ClientError {
            detail: if error_text.is_empty() {
                format!("real-debrid torrent failed with status `{other}`")
            } else {
                format!("real-debrid torrent status `{other}`: {error_text}")
            },
        }),
    }
}

pub fn is_infringing_signal(
    http_status: Option<StatusCode>,
    error_code: Option<i32>,
    torrent_status: Option<&str>,
    error_message: Option<&str>,
) -> bool {
    if http_status == Some(StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS) {
        return true;
    }
    if error_code == Some(35) {
        return true;
    }
    if let Some(status) = torrent_status {
        let lower = status.trim().to_ascii_lowercase();
        if lower == "infringing" {
            return true;
        }
    }
    if let Some(msg) = error_message {
        let lower = msg.to_ascii_lowercase();
        if lower.contains("infringing") || lower.contains("dmca") || lower.contains("copyright") {
            return true;
        }
    }
    false
}

pub fn inspect_rd_files(
    files: &[RdTorrentFile],
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
) -> Result<Vec<u64>, PayloadRejection> {
    let entries: Vec<TorrentFileEntry> = files
        .iter()
        .map(|f| TorrentFileEntry {
            id: f.id,
            path: f.path.clone(),
            bytes: f.bytes,
        })
        .collect();
    inspect_torrent_files(&entries, expectation, min_large_pack_video_bytes)
}

pub fn select_video_file_ids(files: &[RdTorrentFile], min_large_pack_video_bytes: u64) -> Vec<u64> {
    inspect_rd_files(
        files,
        PayloadExpectation::AnyVideo,
        min_large_pack_video_bytes,
    )
    .unwrap_or_default()
}

#[derive(Clone)]
pub struct RealDebridClient {
    config: RealDebridConfig,
    base_url: Url,
    api_http: Client,
    download_http: Client,
}

impl fmt::Debug for RealDebridClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealDebridClient")
            .field("config", &self.config)
            .finish()
    }
}

impl RealDebridClient {
    pub fn new(config: RealDebridConfig) -> Result<Self, ExtensionError> {
        let mut base = validate_http_base_url(&config.base_url)?;
        if !base.path().ends_with('/') {
            let new_path = format!("{}/", base.path());
            base.set_path(&new_path);
        }

        let mut default_headers = HeaderMap::new();
        let bearer = format!("Bearer {}", config.api_token.expose());
        let mut auth_val =
            HeaderValue::from_str(&bearer).map_err(|_| ExtensionError::InvalidInput {
                message: "invalid real-debrid bearer token characters".to_owned(),
            })?;
        auth_val.set_sensitive(true);
        default_headers.insert(AUTHORIZATION, auth_val);

        let api_http = Client::builder()
            .default_headers(default_headers)
            .user_agent(DEFAULT_USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(config.timeout)
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!(
                    "failed to build real-debrid http client: {}",
                    e.without_url()
                ),
            })?;

        let download_http = Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .connect_timeout(config.connect_timeout)
            .read_timeout(config.read_idle_timeout)
            .redirect(build_media_redirect_policy(
                config.allow_insecure_http_for_tests,
            ))
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!(
                    "failed to build real-debrid download client: {}",
                    e.without_url()
                ),
            })?;

        Ok(Self {
            config,
            base_url: base,
            api_http,
            download_http,
        })
    }

    pub fn config(&self) -> &RealDebridConfig {
        &self.config
    }

    pub fn max_magnet_conversion_polls(&self) -> u32 {
        self.config.max_magnet_conversion_polls
    }

    fn endpoint(&self, rel: &str) -> Result<Url, DownloadFailureCause> {
        let trimmed = rel.trim_start_matches('/');
        join_same_origin(&self.base_url, trimmed)
            .map_err(|e| DownloadFailureCause::from_extension_error(&e))
    }

    fn scrub_secret(&self, text: &str) -> String {
        let token = self.config.api_token.expose();
        if token.is_empty() {
            text.to_owned()
        } else {
            text.replace(token, "[REDACTED]")
        }
    }

    fn parse_api_error(
        &self,
        status: StatusCode,
        headers: &HeaderMap,
        body: &str,
        context: &str,
    ) -> DownloadFailureCause {
        let parsed = serde_json::from_str::<RdApiErrorBody>(body).ok();
        let error_code = parsed.as_ref().and_then(|b| b.error_code);
        let raw_msg = parsed
            .and_then(|b| b.error)
            .unwrap_or_else(|| body.trim().to_owned());
        let safe_msg = self.scrub_secret(&raw_msg);

        if is_infringing_signal(Some(status), error_code, None, Some(&safe_msg)) {
            return DownloadFailureCause::Infringing {
                code: error_code,
                detail: if safe_msg.is_empty() {
                    format!("HTTP {} on {context}", status.as_u16())
                } else {
                    format!("{context}: {safe_msg}")
                },
            };
        }

        if status == StatusCode::UNAUTHORIZED
            || status == StatusCode::FORBIDDEN
            || matches!(error_code, Some(8 | 9))
        {
            return DownloadFailureCause::Unauthorized {
                detail: format!("HTTP {} on {context}", status.as_u16()),
            };
        }

        if status == StatusCode::TOO_MANY_REQUESTS || error_code == Some(34) {
            return DownloadFailureCause::RateLimited {
                retry_after_secs: parse_retry_after(headers),
                detail: format!("HTTP {} on {context}", status.as_u16()),
            };
        }

        DownloadFailureCause::ClientError {
            detail: if safe_msg.is_empty() {
                format!("HTTP {} on {context}", status.as_u16())
            } else {
                format!("HTTP {} on {context}: {safe_msg}", status.as_u16())
            },
        }
    }

    async fn send_api(
        &self,
        method: Method,
        rel_path: &str,
        form: Option<&[(&str, &str)]>,
        raw_body: Option<(&'static str, Vec<u8>)>,
    ) -> Result<String, DownloadFailureCause> {
        let url = self.endpoint(rel_path)?;
        let mut req = self.api_http.request(method, url);
        if let Some(pairs) = form {
            req = req.form(pairs);
        }
        if let Some((content_type, bytes)) = raw_body {
            req = req.header(CONTENT_TYPE, content_type).body(bytes);
        }

        let resp = req.send().await.map_err(|e| {
            let ext = sanitize_reqwest_error(e);
            DownloadFailureCause::ClientError {
                detail: self.scrub_secret(&ext.to_string()),
            }
        })?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = resp.text().await.map_err(|e| {
            let ext = sanitize_reqwest_error(e);
            DownloadFailureCause::ClientError {
                detail: self.scrub_secret(&ext.to_string()),
            }
        })?;

        if status.is_success() {
            Ok(body)
        } else {
            Err(self.parse_api_error(status, &headers, &body, rel_path))
        }
    }

    pub async fn add_magnet(
        &self,
        magnet_uri: &str,
    ) -> Result<RdAddTorrentResponse, DownloadFailureCause> {
        let body = self
            .send_api(
                Method::POST,
                "torrents/addMagnet",
                Some(&[("magnet", magnet_uri)]),
                None,
            )
            .await?;
        serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
            detail: format!("failed to parse addMagnet response: {e}"),
        })
    }

    pub async fn add_torrent_bytes(
        &self,
        torrent_bytes: Vec<u8>,
    ) -> Result<RdAddTorrentResponse, DownloadFailureCause> {
        let body = self
            .send_api(
                Method::PUT,
                "torrents/addTorrent",
                None,
                Some(("application/x-bittorrent", torrent_bytes)),
            )
            .await?;
        serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
            detail: format!("failed to parse addTorrent response: {e}"),
        })
    }

    pub async fn torrent_info(&self, id: &str) -> Result<RdTorrentInfo, DownloadFailureCause> {
        let body = self
            .send_api(Method::GET, &format!("torrents/info/{id}"), None, None)
            .await?;
        serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
            detail: format!(
                "failed to parse torrents/info response: invalid JSON at line {} column {}",
                e.line(),
                e.column()
            ),
        })
    }

    pub async fn select_files(
        &self,
        id: &str,
        file_ids: &[u64],
    ) -> Result<(), DownloadFailureCause> {
        if file_ids.is_empty() {
            return Err(DownloadFailureCause::InvalidPayload {
                reason: "refusing to select empty file list on real-debrid".to_owned(),
            });
        }
        let selection = file_ids
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let _ = self
            .send_api(
                Method::POST,
                &format!("torrents/selectFiles/{id}"),
                Some(&[("files", selection.as_str())]),
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn unrestrict_link(
        &self,
        link: &str,
    ) -> Result<RdUnrestrictedLink, DownloadFailureCause> {
        let body = self
            .send_api(
                Method::POST,
                "unrestrict/link",
                Some(&[("link", link)]),
                None,
            )
            .await?;
        serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
            detail: format!(
                "failed to parse unrestrict/link response: invalid JSON at line {} column {}",
                e.line(),
                e.column()
            ),
        })
    }

    pub async fn list_torrents(&self) -> Result<Vec<RdTorrentInfo>, DownloadFailureCause> {
        let body = self.send_api(Method::GET, "torrents", None, None).await?;
        serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
            detail: format!(
                "failed to parse torrents list response: invalid JSON at line {} column {}",
                e.line(),
                e.column()
            ),
        })
    }

    pub async fn instant_availability(
        &self,
        info_hashes: &[String],
    ) -> Result<RdInstantAvailabilityResult, DownloadFailureCause> {
        let normalized: Vec<String> = info_hashes
            .iter()
            .filter_map(|h| normalize_infohash_hex(h))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if normalized.is_empty() {
            return Ok(RdInstantAvailabilityResult::Available(BTreeMap::new()));
        }

        let mut results = BTreeMap::new();
        for chunk in normalized.chunks(40) {
            let rel_path = format!("torrents/instantAvailability/{}", chunk.join("/"));
            let url = self.endpoint(&rel_path)?;
            let resp = self
                .api_http
                .request(Method::GET, url)
                .send()
                .await
                .map_err(|e| {
                    let ext = sanitize_reqwest_error(e);
                    DownloadFailureCause::ClientError {
                        detail: self.scrub_secret(&ext.to_string()),
                    }
                })?;
            let status = resp.status();
            let headers = resp.headers().clone();
            let body = resp.text().await.map_err(|e| {
                let ext = sanitize_reqwest_error(e);
                DownloadFailureCause::ClientError {
                    detail: self.scrub_secret(&ext.to_string()),
                }
            })?;

            if status == StatusCode::NOT_FOUND {
                return Ok(RdInstantAvailabilityResult::EndpointDisabled);
            }
            if status == StatusCode::FORBIDDEN {
                let parsed_err = serde_json::from_str::<RdApiErrorBody>(&body).ok();
                let is_disabled = parsed_err.as_ref().is_some_and(|e| {
                    e.error_code == Some(37)
                        || e.error
                            .as_deref()
                            .is_some_and(|m| m.to_ascii_lowercase().contains("disabled_endpoint"))
                });
                if is_disabled {
                    return Ok(RdInstantAvailabilityResult::EndpointDisabled);
                }
            }
            if !status.is_success() {
                return Err(self.parse_api_error(
                    status,
                    &headers,
                    &body,
                    "torrents/instantAvailability",
                ));
            }

            let root: Value =
                serde_json::from_str(&body).map_err(|e| DownloadFailureCause::ClientError {
                    detail: format!(
                        "failed to parse instantAvailability response: invalid JSON at line {} column {}",
                        e.line(),
                        e.column()
                    ),
                })?;
            if let Some(map) = root.as_object() {
                for (hash_key, entry) in map {
                    let Some(hash_norm) = normalize_infohash_hex(hash_key) else {
                        continue;
                    };
                    results.insert(hash_norm, parse_instant_availability_entry(entry));
                }
            }
        }
        Ok(RdInstantAvailabilityResult::Available(results))
    }

    pub async fn delete_torrent(&self, id: &str) -> Result<(), DownloadFailureCause> {
        let _ = self
            .send_api(Method::DELETE, &format!("torrents/delete/{id}"), None, None)
            .await?;
        Ok(())
    }

    pub async fn download_unrestricted_file<F>(
        &self,
        unrestricted: &RdUnrestrictedLink,
        dest_dir: &Path,
        on_progress: F,
    ) -> Result<(PathBuf, u64), DownloadFailureCause>
    where
        F: FnMut(u64, u64),
    {
        self.download_unrestricted_file_as(
            unrestricted,
            dest_dir,
            &unrestricted.filename,
            on_progress,
        )
        .await
    }

    pub async fn download_unrestricted_file_as<F>(
        &self,
        unrestricted: &RdUnrestrictedLink,
        dest_dir: &Path,
        filename: &str,
        on_progress: F,
    ) -> Result<(PathBuf, u64), DownloadFailureCause>
    where
        F: FnMut(u64, u64),
    {
        download_to_path_atomic(
            &self.download_http,
            &unrestricted.download,
            dest_dir,
            filename,
            self.config.allow_insecure_http_for_tests,
            on_progress,
        )
        .await
        .map_err(|e| DownloadFailureCause::from_extension_error(&e))
    }

    pub async fn fetch_torrent_url(&self, url: &str) -> Result<Vec<u8>, DownloadFailureCause> {
        if let Some(path) = url.strip_prefix("file://") {
            return tokio::fs::read(path)
                .await
                .map_err(|e| DownloadFailureCause::ClientError {
                    detail: format!("failed to read local torrent file: {e}"),
                });
        }
        if !url.starts_with("http://") && !url.starts_with("https://") && Path::new(url).exists() {
            return tokio::fs::read(url)
                .await
                .map_err(|e| DownloadFailureCause::ClientError {
                    detail: format!("failed to read local torrent path: {e}"),
                });
        }
        let resp =
            self.download_http.get(url).send().await.map_err(|e| {
                DownloadFailureCause::from_extension_error(&sanitize_reqwest_error(e))
            })?;
        if !resp.status().is_success() {
            return Err(DownloadFailureCause::ClientError {
                detail: format!(
                    "HTTP {} fetching torrent {}",
                    resp.status().as_u16(),
                    redact_url(url)
                ),
            });
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| DownloadFailureCause::from_extension_error(&sanitize_reqwest_error(e)))
    }

    pub fn info_to_download_item(info: &RdTorrentInfo) -> DownloadItem {
        let phase = classify_rd_info(info);
        let (state, progress, error) = match phase {
            RdTorrentPhase::MagnetConversion | RdTorrentPhase::WaitingFilesSelection => {
                (DownloadState::Resolving, 0, None)
            }
            RdTorrentPhase::Caching { progress_bps: bps } => {
                (DownloadState::Downloading, bps, None)
            }
            RdTorrentPhase::ReadyToDownload { .. } => (DownloadState::Completed, 10_000, None),
            RdTorrentPhase::Failed(cause) => (DownloadState::Failed, 0, Some(cause.to_string())),
        };
        let downloaded_bytes = if info.bytes > 0 {
            ((u128::from(info.bytes) * u128::from(progress)) / 10_000) as u64
        } else {
            0
        };
        DownloadItem {
            id: info.id.clone(),
            protocol: DownloadProtocol::RealDebrid,
            name: info.filename.clone(),
            state,
            progress_bps: progress_bps(downloaded_bytes, info.bytes).max(progress),
            total_bytes: info.bytes,
            downloaded_bytes,
            output_path: None,
            error,
        }
    }
}

#[async_trait]
impl DownloadClient for RealDebridClient {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn submit(&self, request: &DownloadRequest) -> Result<DownloadItem, ExtensionError> {
        let added = if let Some(magnet) = &request.magnet_uri {
            self.add_magnet(magnet)
                .await
                .map_err(DownloadFailureCause::into_extension_error)?
        } else if let Some(torrent_url) = &request.torrent_url {
            let bytes = self
                .fetch_torrent_url(torrent_url)
                .await
                .map_err(DownloadFailureCause::into_extension_error)?;
            inspect_torrent_bytes(
                &bytes,
                PayloadExpectation::AnyVideo,
                self.config.min_video_bytes_for_large_pack,
            )
            .map_err(|rej| {
                DownloadFailureCause::InvalidPayload {
                    reason: rej.to_string(),
                }
                .into_extension_error()
            })?;
            self.add_torrent_bytes(bytes)
                .await
                .map_err(DownloadFailureCause::into_extension_error)?
        } else if let Some(hash) = &request.info_hash {
            self.add_magnet(&magnet_from_infohash(hash))
                .await
                .map_err(DownloadFailureCause::into_extension_error)?
        } else {
            return Err(ExtensionError::InvalidInput {
                message: "download request requires magnet_uri, torrent_url, or info_hash"
                    .to_owned(),
            });
        };

        let info = self
            .torrent_info(&added.id)
            .await
            .map_err(DownloadFailureCause::into_extension_error)?;

        match classify_rd_info(&info) {
            RdTorrentPhase::Failed(cause) => Err(cause.into_extension_error()),
            RdTorrentPhase::WaitingFilesSelection => {
                let selected_ids = match inspect_rd_files(
                    &info.files,
                    PayloadExpectation::AnyVideo,
                    self.config.min_video_bytes_for_large_pack,
                ) {
                    Ok(ids) => ids,
                    Err(rej) => {
                        let _ = self.delete_torrent(&added.id).await;
                        return Err(DownloadFailureCause::InvalidPayload {
                            reason: rej.to_string(),
                        }
                        .into_extension_error());
                    }
                };
                self.select_files(&added.id, &selected_ids)
                    .await
                    .map_err(DownloadFailureCause::into_extension_error)?;
                let refreshed = self
                    .torrent_info(&added.id)
                    .await
                    .map_err(DownloadFailureCause::into_extension_error)?;
                if let RdTorrentPhase::Failed(cause) = classify_rd_info(&refreshed) {
                    return Err(cause.into_extension_error());
                }
                Ok(Self::info_to_download_item(&refreshed))
            }
            _ => Ok(Self::info_to_download_item(&info)),
        }
    }

    async fn list(&self) -> Result<Vec<DownloadItem>, ExtensionError> {
        let items = self
            .list_torrents()
            .await
            .map_err(DownloadFailureCause::into_extension_error)?;
        Ok(items.iter().map(Self::info_to_download_item).collect())
    }

    async fn cancel(&self, id: &str, _delete_files: bool) -> Result<(), ExtensionError> {
        self.delete_torrent(id)
            .await
            .map_err(DownloadFailureCause::into_extension_error)
    }
}

fn parse_instant_availability_entry(entry: &Value) -> RdCachedVariantInfo {
    let Some(variants) = entry.get("rd").and_then(Value::as_array) else {
        return RdCachedVariantInfo {
            cached: false,
            total_bytes: 0,
            primary_filename: None,
        };
    };

    let mut best_total: u64 = 0;
    let mut best_file: Option<(u64, String)> = None;
    let mut has_variant = false;

    for variant in variants {
        let Some(files) = variant.as_object() else {
            continue;
        };
        if files.is_empty() {
            continue;
        }
        has_variant = true;
        let mut variant_total: u64 = 0;
        for file_val in files.values() {
            let size = file_val
                .get("filesize")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            variant_total = variant_total.saturating_add(size);
            if let Some(name) = file_val
                .get("filename")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let replace = best_file
                    .as_ref()
                    .is_none_or(|(prev_size, _)| size > *prev_size);
                if replace {
                    best_file = Some((size, name.to_owned()));
                }
            }
        }
        if variant_total > best_total {
            best_total = variant_total;
        }
    }

    RdCachedVariantInfo {
        cached: has_variant,
        total_bytes: best_total,
        primary_filename: best_file.map(|(_, name)| name),
    }
}
