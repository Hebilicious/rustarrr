use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::cookie::Jar;
use reqwest::header::{ORIGIN, REFERER};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, StatusCode};
use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState, ExtensionError,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use url::Url;

use crate::http::{
    SecretString, extract_infohash_from_magnet, join_same_origin, magnet_from_infohash,
    progress_bps, redact_url, sanitize_reqwest_error, validate_http_base_url,
};
use crate::seeding::SeedingPolicy;

const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";

#[derive(Clone)]
pub struct QBittorrentConfig {
    pub id: String,
    pub base_url: String,
    pub username: SecretString,
    pub password: SecretString,
    pub category: Option<String>,
    pub save_path: Option<String>,
    pub seeding_policy: SeedingPolicy,
    pub timeout: Duration,
}

impl QBittorrentConfig {
    pub fn new(
        base_url: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            id: "qbittorrent".to_owned(),
            base_url: base_url.into(),
            username: SecretString::new(username),
            password: SecretString::new(password),
            category: None,
            save_path: None,
            seeding_policy: SeedingPolicy::default(),
            timeout: Duration::from_secs(30),
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    pub fn with_save_path(mut self, save_path: impl Into<String>) -> Self {
        self.save_path = Some(save_path.into());
        self
    }

    pub fn with_seeding_policy(mut self, policy: SeedingPolicy) -> Self {
        self.seeding_policy = policy;
        self
    }
}

impl fmt::Debug for QBittorrentConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QBittorrentConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("username", &self.username)
            .field("password", &self.password)
            .field("category", &self.category)
            .field("save_path", &self.save_path)
            .field("seeding_policy", &self.seeding_policy)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QBitTorrentInfo {
    pub hash: String,
    pub name: String,
    pub state: String,
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub total_size: u64,
    #[serde(default)]
    pub downloaded: u64,
    #[serde(default)]
    pub completed: u64,
    #[serde(default)]
    pub amount_left: Option<u64>,
    #[serde(default)]
    pub uploaded: u64,
    #[serde(default)]
    pub ratio: f64,
    #[serde(default)]
    pub seeding_time: u64,
    #[serde(default)]
    pub content_path: Option<String>,
    #[serde(default)]
    pub save_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QBitSeedingOutcome {
    InProgress,
    RemovedAfterPolicy { output_path: Option<String> },
    StillSeeding { uploaded_bytes: u64 },
}

#[derive(Default)]
struct AuthState {
    epoch: u64,
    authenticated: bool,
}

#[derive(Clone)]
pub struct QBittorrentClient {
    config: QBittorrentConfig,
    base_url: Url,
    origin_header: String,
    http: Client,
    download_http: Client,
    auth: Arc<Mutex<AuthState>>,
}

impl fmt::Debug for QBittorrentClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QBittorrentClient")
            .field("config", &self.config)
            .finish()
    }
}

impl QBittorrentClient {
    pub fn new(config: QBittorrentConfig) -> Result<Self, ExtensionError> {
        let mut base_url = validate_http_base_url(&config.base_url)?;
        if !base_url.path().ends_with('/') {
            let new_path = format!("{}/", base_url.path());
            base_url.set_path(&new_path);
        }
        let origin_header = base_url.origin().ascii_serialization();
        let jar = Arc::new(Jar::default());

        // Disable automatic redirects so the SID cookie is never sent cross-origin.
        let http = Client::builder()
            .cookie_provider(jar)
            .user_agent(DEFAULT_USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(config.timeout)
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!(
                    "failed to build qbittorrent http client: {}",
                    e.without_url()
                ),
            })?;

        let download_http = Client::builder()
            .user_agent(DEFAULT_USER_AGENT)
            .timeout(config.timeout)
            .build()
            .map_err(|e| ExtensionError::Internal {
                message: format!("failed to build torrent fetch client: {}", e.without_url()),
            })?;

        Ok(Self {
            config,
            base_url,
            origin_header,
            http,
            download_http,
            auth: Arc::new(Mutex::new(AuthState::default())),
        })
    }

    pub fn config(&self) -> &QBittorrentConfig {
        &self.config
    }

    fn endpoint(&self, rel: &str) -> Result<Url, ExtensionError> {
        let trimmed = rel.trim_start_matches('/');
        join_same_origin(&self.base_url, trimmed)
    }

    fn scrub_secrets(&self, raw: &str) -> String {
        let mut out = raw.to_owned();
        for secret in [self.config.username.expose(), self.config.password.expose()] {
            if !secret.is_empty() {
                out = out.replace(secret, "[REDACTED]");
            }
        }
        if let Some(pos) = out.to_ascii_lowercase().find("sid=") {
            let prefix = &out[..pos];
            out = format!("{prefix}SID=[REDACTED]");
        }
        out
    }

    async fn login_locked(&self, state: &mut AuthState) -> Result<u64, ExtensionError> {
        let url = self.endpoint("api/v2/auth/login")?;
        let resp = self
            .http
            .post(url)
            .header(ORIGIN, &self.origin_header)
            .header(REFERER, &self.origin_header)
            .form(&[
                ("username", self.config.username.expose()),
                ("password", self.config.password.expose()),
            ])
            .send()
            .await
            .map_err(|e| self.sanitize_err(e))?;

        let status = resp.status();
        let body = resp.text().await.map_err(|e| self.sanitize_err(e))?;
        if status == StatusCode::OK && body.trim() == "Ok." {
            state.epoch = state.epoch.saturating_add(1);
            state.authenticated = true;
            return Ok(state.epoch);
        }

        state.authenticated = false;
        Err(ExtensionError::Unauthorized {
            message: format!("qbittorrent login rejected (HTTP {})", status.as_u16()),
        })
    }

    async fn ensure_authenticated(&self) -> Result<u64, ExtensionError> {
        let mut guard = self.auth.lock().await;
        if guard.authenticated {
            return Ok(guard.epoch);
        }
        self.login_locked(&mut guard).await
    }

    async fn reauthenticate_single_flight(&self, failed_epoch: u64) -> Result<u64, ExtensionError> {
        let mut guard = self.auth.lock().await;
        if guard.authenticated && guard.epoch > failed_epoch {
            return Ok(guard.epoch);
        }
        guard.authenticated = false;
        self.login_locked(&mut guard).await
    }

    fn sanitize_err(&self, err: reqwest::Error) -> ExtensionError {
        let base = sanitize_reqwest_error(err);
        match base {
            ExtensionError::Unavailable { message } => ExtensionError::Unavailable {
                message: self.scrub_secrets(&message),
            },
            other => other,
        }
    }

    async fn execute_with_reauth<F>(
        &self,
        mut build: F,
    ) -> Result<(StatusCode, String), ExtensionError>
    where
        F: FnMut() -> Result<reqwest::RequestBuilder, ExtensionError>,
    {
        let epoch = self.ensure_authenticated().await?;
        let resp = build()?
            .header(ORIGIN, &self.origin_header)
            .header(REFERER, &self.origin_header)
            .send()
            .await
            .map_err(|e| self.sanitize_err(e))?;

        if resp.status() != StatusCode::FORBIDDEN {
            let status = resp.status();
            let text = resp.text().await.map_err(|e| self.sanitize_err(e))?;
            return Ok((status, text));
        }

        let _ = self.reauthenticate_single_flight(epoch).await?;
        let retry = build()?
            .header(ORIGIN, &self.origin_header)
            .header(REFERER, &self.origin_header)
            .send()
            .await
            .map_err(|e| self.sanitize_err(e))?;
        let status = retry.status();
        let text = retry.text().await.map_err(|e| self.sanitize_err(e))?;
        if status == StatusCode::FORBIDDEN {
            return Err(ExtensionError::Unauthorized {
                message: "qbittorrent returned HTTP 403 after re-authentication".to_owned(),
            });
        }
        Ok((status, text))
    }

    fn apply_common_add_fields(
        &self,
        mut form: Form,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
    ) -> Form {
        if let Some(save) = save_dir.or(self.config.save_path.as_deref()) {
            form = form.text("savepath", save.to_owned());
        }
        if let Some(cat) = &self.config.category {
            form = form.text("category", cat.clone());
        }
        if sequential {
            form = form
                .text("sequentialDownload", "true")
                .text("firstLastPiecePrio", "true");
        }
        match policy {
            SeedingPolicy::MoveAndRemoveAtZero => {
                form = form.text("ratioLimit", "0").text("seedingTimeLimit", "0");
            }
            SeedingPolicy::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => {
                let ratio = f64::from(target_ratio_bps) / 10_000.0;
                form = form.text("ratioLimit", format!("{ratio:.4}"));
                if let Some(secs) = max_seed_secs {
                    let mins = secs.div_ceil(60);
                    form = form.text("seedingTimeLimit", mins.to_string());
                }
            }
        }
        form
    }

    pub async fn add_magnet(
        &self,
        magnet_uri: &str,
        save_dir: Option<&str>,
        sequential: bool,
    ) -> Result<(), ExtensionError> {
        self.add_magnet_with_policy(magnet_uri, save_dir, sequential, self.config.seeding_policy)
            .await
    }

    pub async fn add_magnet_with_policy(
        &self,
        magnet_uri: &str,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
    ) -> Result<(), ExtensionError> {
        let url = self.endpoint("api/v2/torrents/add")?;
        let (status, body) = self
            .execute_with_reauth(|| {
                let form = Form::new().text("urls", magnet_uri.to_owned());
                let form = self.apply_common_add_fields(form, save_dir, sequential, policy);
                Ok(self.http.request(Method::POST, url.clone()).multipart(form))
            })
            .await?;

        if status.is_success() && (body.trim() == "Ok." || body.trim().is_empty()) {
            Ok(())
        } else {
            Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/add failed (HTTP {}): {}",
                    status.as_u16(),
                    self.scrub_secrets(body.trim())
                ),
            })
        }
    }

    pub async fn add_torrent_bytes(
        &self,
        filename: &str,
        torrent_bytes: Vec<u8>,
        save_dir: Option<&str>,
        sequential: bool,
    ) -> Result<(), ExtensionError> {
        self.add_torrent_bytes_with_policy(
            filename,
            torrent_bytes,
            save_dir,
            sequential,
            self.config.seeding_policy,
        )
        .await
    }

    pub async fn add_torrent_bytes_with_policy(
        &self,
        filename: &str,
        torrent_bytes: Vec<u8>,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
    ) -> Result<(), ExtensionError> {
        let url = self.endpoint("api/v2/torrents/add")?;
        let file_name = if filename.ends_with(".torrent") {
            filename.to_owned()
        } else {
            format!("{filename}.torrent")
        };

        let (status, body) = self
            .execute_with_reauth(|| {
                let part = Part::bytes(torrent_bytes.clone())
                    .file_name(file_name.clone())
                    .mime_str("application/x-bittorrent")
                    .map_err(|e| ExtensionError::Internal {
                        message: format!("invalid torrent multipart mime: {e}"),
                    })?;
                let form = Form::new().part("torrents", part);
                let form = self.apply_common_add_fields(form, save_dir, sequential, policy);
                Ok(self.http.request(Method::POST, url.clone()).multipart(form))
            })
            .await?;

        if status.is_success() && (body.trim() == "Ok." || body.trim().is_empty()) {
            Ok(())
        } else {
            Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/add bytes failed (HTTP {}): {}",
                    status.as_u16(),
                    self.scrub_secrets(body.trim())
                ),
            })
        }
    }

    pub async fn torrents_info(
        &self,
        hashes: Option<&str>,
    ) -> Result<Vec<QBitTorrentInfo>, ExtensionError> {
        let mut path = "api/v2/torrents/info".to_owned();
        let mut query_parts = Vec::new();
        if let Some(h) = hashes {
            query_parts.push(format!("hashes={h}"));
        }
        if let Some(cat) = &self.config.category {
            query_parts.push(format!("category={cat}"));
        }
        if !query_parts.is_empty() {
            path.push('?');
            path.push_str(&query_parts.join("&"));
        }
        let url = self.endpoint(&path)?;

        let (status, body) = self
            .execute_with_reauth(|| Ok(self.http.request(Method::GET, url.clone())))
            .await?;

        if !status.is_success() {
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/info returned HTTP {}",
                    status.as_u16()
                ),
            });
        }

        serde_json::from_str(&body).map_err(|e| ExtensionError::Internal {
            message: format!("failed to parse qbittorrent torrents/info: {e}"),
        })
    }

    pub async fn stop_torrent(&self, hash: &str) -> Result<(), ExtensionError> {
        // qBittorrent v5 renamed /torrents/pause to /torrents/stop; fall back on 404.
        let stop_url = self.endpoint("api/v2/torrents/stop")?;
        let (status, _) = self
            .execute_with_reauth(|| {
                Ok(self
                    .http
                    .request(Method::POST, stop_url.clone())
                    .form(&[("hashes", hash)]))
            })
            .await?;
        if status.is_success() {
            return Ok(());
        }
        if status == StatusCode::NOT_FOUND {
            let pause_url = self.endpoint("api/v2/torrents/pause")?;
            let (pause_status, _) = self
                .execute_with_reauth(|| {
                    Ok(self
                        .http
                        .request(Method::POST, pause_url.clone())
                        .form(&[("hashes", hash)]))
                })
                .await?;
            if pause_status.is_success() {
                return Ok(());
            }
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/pause returned HTTP {}",
                    pause_status.as_u16()
                ),
            });
        }
        Err(ExtensionError::Unavailable {
            message: format!(
                "qbittorrent torrents/stop returned HTTP {}",
                status.as_u16()
            ),
        })
    }

    pub async fn delete_torrent(
        &self,
        hash: &str,
        delete_files: bool,
    ) -> Result<(), ExtensionError> {
        let url = self.endpoint("api/v2/torrents/delete")?;
        let delete_flag = if delete_files { "true" } else { "false" };
        let (status, _) = self
            .execute_with_reauth(|| {
                Ok(self
                    .http
                    .request(Method::POST, url.clone())
                    .form(&[("hashes", hash), ("deleteFiles", delete_flag)]))
            })
            .await?;
        if status.is_success() {
            Ok(())
        } else {
            Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/delete returned HTTP {}",
                    status.as_u16()
                ),
            })
        }
    }

    pub async fn enforce_seeding_policy(
        &self,
        hash: &str,
        policy: SeedingPolicy,
    ) -> Result<QBitSeedingOutcome, ExtensionError> {
        let infos = self.torrents_info(Some(hash)).await?;
        let Some(info) = infos.into_iter().next() else {
            return Err(ExtensionError::NotFound {
                message: format!("qbittorrent hash `{hash}` not found"),
            });
        };

        let is_complete = is_qbit_completed(&info);
        if !is_complete {
            return Ok(QBitSeedingOutcome::InProgress);
        }

        let total = info.total_size.max(info.size);
        let output_path = info.content_path.clone().or(info.save_path.clone());
        if policy.is_seeding_complete(info.uploaded, total, info.seeding_time) {
            let _ = self.stop_torrent(hash).await;
            self.delete_torrent(hash, false).await?;
            return Ok(QBitSeedingOutcome::RemovedAfterPolicy { output_path });
        }

        Ok(QBitSeedingOutcome::StillSeeding {
            uploaded_bytes: info.uploaded,
        })
    }

    async fn fetch_torrent_bytes(&self, url: &str) -> Result<Vec<u8>, ExtensionError> {
        if let Some(path) = url.strip_prefix("file://") {
            return tokio::fs::read(path)
                .await
                .map_err(|e| ExtensionError::Internal {
                    message: format!("failed to read local torrent file: {e}"),
                });
        }
        if !url.starts_with("http://") && !url.starts_with("https://") && Path::new(url).exists() {
            return tokio::fs::read(url)
                .await
                .map_err(|e| ExtensionError::Internal {
                    message: format!("failed to read local torrent path: {e}"),
                });
        }
        let resp = self
            .download_http
            .get(url)
            .send()
            .await
            .map_err(|e| self.sanitize_err(e))?;
        if !resp.status().is_success() {
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "HTTP {} fetching torrent {}",
                    resp.status().as_u16(),
                    redact_url(url)
                ),
            });
        }
        resp.bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| self.sanitize_err(e))
    }

    pub fn info_to_download_item(info: &QBitTorrentInfo) -> DownloadItem {
        let total_bytes = info.total_size.max(info.size);
        let downloaded_bytes = info
            .completed
            .max(info.downloaded)
            .min(total_bytes.max(info.downloaded));
        let pct_bps = if info.progress.is_finite() {
            (info.progress.clamp(0.0, 1.0) * 10_000.0).round() as u16
        } else {
            progress_bps(downloaded_bytes, total_bytes)
        };
        let state = map_qbit_state(&info.state);
        let error = matches!(state, DownloadState::Failed)
            .then(|| format!("qbittorrent state `{}`", info.state));

        DownloadItem {
            id: info.hash.clone(),
            protocol: DownloadProtocol::QBittorrent,
            name: info.name.clone(),
            state,
            progress_bps: pct_bps,
            total_bytes,
            downloaded_bytes,
            output_path: info.content_path.clone().or_else(|| info.save_path.clone()),
            error,
        }
    }
}

pub fn is_qbit_completed(info: &QBitTorrentInfo) -> bool {
    let in_completed_state = matches!(
        info.state.as_str(),
        "uploading" | "stalledUP" | "queuedUP" | "forcedUP" | "pausedUP" | "stoppedUP"
    );
    if !in_completed_state {
        return false;
    }
    info.progress >= 1.0 || info.amount_left == Some(0)
}

fn map_qbit_state(state: &str) -> DownloadState {
    match state {
        "error" | "missingFiles" => DownloadState::Failed,
        "metaDL" | "allocating" | "checkingDL" | "checkingUP" | "checkingResumeData" | "moving" => {
            DownloadState::Resolving
        }
        "queuedDL" => DownloadState::Queued,
        "downloading" | "forcedDL" | "stalledDL" => DownloadState::Downloading,
        "pausedDL" | "stoppedDL" => DownloadState::Paused,
        "uploading" | "stalledUP" | "queuedUP" | "forcedUP" => DownloadState::Seeding,
        "pausedUP" | "stoppedUP" => DownloadState::Completed,
        _ => DownloadState::Downloading,
    }
}

impl QBittorrentClient {
    pub async fn submit_with_policy(
        &self,
        request: &DownloadRequest,
        policy: SeedingPolicy,
    ) -> Result<DownloadItem, ExtensionError> {
        let mut expected_hash = request.info_hash.as_ref().map(|h| h.to_ascii_lowercase());

        if let Some(magnet) = &request.magnet_uri {
            if expected_hash.is_none() {
                expected_hash = extract_infohash_from_magnet(magnet);
            }
            self.add_magnet_with_policy(
                magnet,
                request.save_dir.as_deref(),
                request.sequential,
                policy,
            )
            .await?;
        } else if let Some(torrent_url) = &request.torrent_url {
            let bytes = self.fetch_torrent_bytes(torrent_url).await?;
            if expected_hash.is_none()
                && let Ok(parsed) = librqbit::torrent_from_bytes(&bytes)
            {
                expected_hash = Some(parsed.info_hash.as_string());
            }
            self.add_torrent_bytes_with_policy(
                &request.title,
                bytes,
                request.save_dir.as_deref(),
                request.sequential,
                policy,
            )
            .await?;
        } else if let Some(hash) = &request.info_hash {
            self.add_magnet_with_policy(
                &magnet_from_infohash(hash),
                request.save_dir.as_deref(),
                request.sequential,
                policy,
            )
            .await?;
        } else {
            return Err(ExtensionError::InvalidInput {
                message: "download request requires magnet_uri, torrent_url, or info_hash"
                    .to_owned(),
            });
        }

        if let Some(hash) = expected_hash.as_deref()
            && let Ok(infos) = self.torrents_info(Some(hash)).await
            && let Some(found) = infos.first()
        {
            return Ok(Self::info_to_download_item(found));
        }

        let id = expected_hash.unwrap_or_else(|| request.release_guid.clone());
        Ok(DownloadItem {
            id,
            protocol: DownloadProtocol::QBittorrent,
            name: request.title.clone(),
            state: DownloadState::Queued,
            progress_bps: 0,
            total_bytes: 0,
            downloaded_bytes: 0,
            output_path: request.save_dir.clone(),
            error: None,
        })
    }
}

#[async_trait]
impl DownloadClient for QBittorrentClient {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn submit(&self, request: &DownloadRequest) -> Result<DownloadItem, ExtensionError> {
        self.submit_with_policy(request, self.config.seeding_policy)
            .await
    }

    async fn list(&self) -> Result<Vec<DownloadItem>, ExtensionError> {
        let infos = self.torrents_info(None).await?;
        Ok(infos.iter().map(Self::info_to_download_item).collect())
    }

    async fn cancel(&self, id: &str, delete_files: bool) -> Result<(), ExtensionError> {
        let _ = self.stop_torrent(id).await;
        self.delete_torrent(id, delete_files).await
    }
}
