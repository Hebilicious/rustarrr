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

use crate::error::{DownloadError, DownloadResult};
use crate::http::{
    SecretString, extract_infohash_from_magnet, join_same_origin, magnet_from_infohash,
    normalize_infohash_hex, progress_bps, redact_url, sanitize_reqwest_error,
    validate_http_base_url,
};
use crate::payload::{
    DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, PayloadExpectation, PayloadRejection, TorrentFileEntry,
    inspect_torrent_bytes_detailed, inspect_torrent_files, unselected_file_ids,
};
use crate::seeding::SeedingPolicy;

const DEFAULT_USER_AGENT: &str = "rustarrr/0.1 (+https://github.com/Hebilicious/rustarrr)";
const DEFAULT_MAGNET_METADATA_TIMEOUT: Duration = Duration::from_secs(60);
const INITIAL_METADATA_POLL_DELAY: Duration = Duration::from_millis(25);
const MAX_METADATA_POLL_DELAY: Duration = Duration::from_millis(250);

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
    pub magnet_metadata_timeout: Duration,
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
            magnet_metadata_timeout: DEFAULT_MAGNET_METADATA_TIMEOUT,
        }
    }

    pub fn with_magnet_metadata_timeout(mut self, timeout: Duration) -> Self {
        self.magnet_metadata_timeout = timeout.max(Duration::from_millis(50));
        self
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
            .field("magnet_metadata_timeout", &self.magnet_metadata_timeout)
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QBitTorrentFile {
    #[serde(default)]
    pub index: Option<u64>,
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QBitRecoveryDisposition {
    AlreadyActive,
    NeedsVerification,
    RemoteError(String),
}

pub(crate) fn classify_qbit_recovery(info: &QBitTorrentInfo) -> QBitRecoveryDisposition {
    match info.state.as_str() {
        "downloading" | "forcedDL" | "stalledDL" | "queuedDL" | "uploading" | "stalledUP"
        | "queuedUP" | "forcedUP" | "pausedUP" | "stoppedUP" => {
            QBitRecoveryDisposition::AlreadyActive
        }
        "error" | "missingFiles" => {
            QBitRecoveryDisposition::RemoteError(format!("qbittorrent state `{}`", info.state))
        }
        _ => QBitRecoveryDisposition::NeedsVerification,
    }
}

pub(crate) fn resolve_magnet_hash(
    magnet_uri: &str,
    expected_hash: Option<&str>,
) -> Result<String, ExtensionError> {
    let magnet_hash =
        extract_infohash_from_magnet(magnet_uri).ok_or_else(|| ExtensionError::InvalidInput {
            message: "magnet URI missing valid btih info-hash for payload verification".to_owned(),
        })?;
    if let Some(raw_expected) = expected_hash {
        let normalized_expected =
            normalize_infohash_hex(raw_expected).ok_or_else(|| ExtensionError::InvalidInput {
                message: "request info_hash is not a valid btih info-hash".to_owned(),
            })?;
        if normalized_expected != magnet_hash {
            return Err(ExtensionError::InvalidInput {
                message: format!(
                    "magnet URI info-hash `{magnet_hash}` does not match request info_hash `{normalized_expected}`"
                ),
            });
        }
    }
    Ok(magnet_hash)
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
        paused: bool,
    ) -> Form {
        if let Some(save) = save_dir.or(self.config.save_path.as_deref()) {
            form = form.text("savepath", save.to_owned());
        }
        if let Some(cat) = &self.config.category {
            form = form.text("category", cat.clone());
        }
        if paused {
            // Send both v4 (`paused`) and v5 (`stopped`) flags so either qBittorrent version holds the torrent before inspection.
            form = form.text("paused", "true").text("stopped", "true");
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

    async fn post_magnet_raw(
        &self,
        magnet_uri: &str,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
        paused: bool,
    ) -> Result<(), ExtensionError> {
        let url = self.endpoint("api/v2/torrents/add")?;
        let (status, body) = self
            .execute_with_reauth(|| {
                let form = Form::new().text("urls", magnet_uri.to_owned());
                let form = self.apply_common_add_fields(form, save_dir, sequential, policy, paused);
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

    async fn post_torrent_bytes_raw(
        &self,
        filename: &str,
        torrent_bytes: Vec<u8>,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
        paused: bool,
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
                let form = self.apply_common_add_fields(form, save_dir, sequential, policy, paused);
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

    pub async fn torrent_files(
        &self,
        hash: &str,
    ) -> Result<Option<Vec<QBitTorrentFile>>, ExtensionError> {
        let url = self.endpoint(&format!("api/v2/torrents/files?hash={hash}"))?;
        let (status, body) = self
            .execute_with_reauth(|| Ok(self.http.request(Method::GET, url.clone())))
            .await?;

        if status == StatusCode::NOT_FOUND || status == StatusCode::CONFLICT {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/files returned HTTP {}",
                    status.as_u16()
                ),
            });
        }

        serde_json::from_str(&body)
            .map(Some)
            .map_err(|e| ExtensionError::Internal {
                message: format!("failed to parse qbittorrent torrents/files: {e}"),
            })
    }

    async fn try_set_file_priority(
        &self,
        hash: &str,
        file_ids: &[u64],
        priority: u8,
    ) -> Result<bool, ExtensionError> {
        if file_ids.is_empty() {
            return Ok(true);
        }
        let url = self.endpoint("api/v2/torrents/filePrio")?;
        let ids = file_ids
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join("|");
        let prio = priority.to_string();
        let (status, _) = self
            .execute_with_reauth(|| {
                Ok(self.http.request(Method::POST, url.clone()).form(&[
                    ("hash", hash),
                    ("id", ids.as_str()),
                    ("priority", prio.as_str()),
                ]))
            })
            .await?;

        if status.is_success() {
            return Ok(true);
        }
        if status == StatusCode::NOT_FOUND || status == StatusCode::CONFLICT {
            return Ok(false);
        }
        Err(ExtensionError::Unavailable {
            message: format!(
                "qbittorrent torrents/filePrio returned HTTP {}",
                status.as_u16()
            ),
        })
    }

    pub async fn set_file_priority(
        &self,
        hash: &str,
        file_ids: &[u64],
        priority: u8,
    ) -> Result<(), ExtensionError> {
        if self.try_set_file_priority(hash, file_ids, priority).await? {
            Ok(())
        } else {
            Err(ExtensionError::NotFound {
                message: format!("qbittorrent hash `{hash}` not ready for filePrio"),
            })
        }
    }

    pub async fn start_torrent(&self, hash: &str) -> Result<(), ExtensionError> {
        // qBittorrent v5 renamed /torrents/resume to /torrents/start; fall back on 404.
        let start_url = self.endpoint("api/v2/torrents/start")?;
        let (status, _) = self
            .execute_with_reauth(|| {
                Ok(self
                    .http
                    .request(Method::POST, start_url.clone())
                    .form(&[("hashes", hash)]))
            })
            .await?;
        if status.is_success() {
            return Ok(());
        }
        if status == StatusCode::NOT_FOUND {
            let resume_url = self.endpoint("api/v2/torrents/resume")?;
            let (resume_status, _) = self
                .execute_with_reauth(|| {
                    Ok(self
                        .http
                        .request(Method::POST, resume_url.clone())
                        .form(&[("hashes", hash)]))
                })
                .await?;
            if resume_status.is_success() {
                return Ok(());
            }
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "qbittorrent torrents/resume returned HTTP {}",
                    resume_status.as_u16()
                ),
            });
        }
        Err(ExtensionError::Unavailable {
            message: format!(
                "qbittorrent torrents/start returned HTTP {}",
                status.as_u16()
            ),
        })
    }

    async fn wait_poll_budget(
        deadline: tokio::time::Instant,
        poll_delay: &mut Duration,
        delay: bool,
    ) -> Option<Duration> {
        if delay {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            tokio::time::sleep((*poll_delay).min(deadline - now)).await;
            *poll_delay = (*poll_delay * 2).min(MAX_METADATA_POLL_DELAY);
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if delay && remaining.is_zero() {
            None
        } else {
            Some(remaining.max(Duration::from_millis(1)))
        }
    }

    async fn drive_verify_machine(
        &self,
        mut machine: QBitVerifyMachine,
        first_event: QBitVerifyEvent,
    ) -> DownloadResult<String> {
        let metadata_deadline = tokio::time::Instant::now() + self.config.magnet_metadata_timeout;
        let mut file_prio_deadline: Option<tokio::time::Instant> = None;
        let mut poll_delay = INITIAL_METADATA_POLL_DELAY;
        let mut next_effect = machine.apply(first_event);

        while let Some(effect) = next_effect {
            match effect {
                QBitVerifyEffect::PollFiles { hash, delay } => {
                    let event =
                        match Self::wait_poll_budget(metadata_deadline, &mut poll_delay, delay)
                            .await
                        {
                            None => QBitVerifyEvent::MetadataTimedOut {
                                timeout: self.config.magnet_metadata_timeout,
                            },
                            Some(budget) => {
                                match tokio::time::timeout(budget, self.torrent_files(&hash)).await
                                {
                                    Err(_) => QBitVerifyEvent::MetadataTimedOut {
                                        timeout: self.config.magnet_metadata_timeout,
                                    },
                                    Ok(Ok(Some(files))) if !files.is_empty() => {
                                        poll_delay = INITIAL_METADATA_POLL_DELAY;
                                        let entries = files
                                            .into_iter()
                                            .enumerate()
                                            .map(|(pos, f)| TorrentFileEntry {
                                                id: f.index.unwrap_or(pos as u64),
                                                path: f.name,
                                                bytes: f.size,
                                            })
                                            .collect();
                                        QBitVerifyEvent::MetadataResolved { files: entries }
                                    }
                                    Ok(Ok(_)) => {
                                        if tokio::time::Instant::now() >= metadata_deadline {
                                            QBitVerifyEvent::MetadataTimedOut {
                                                timeout: self.config.magnet_metadata_timeout,
                                            }
                                        } else {
                                            QBitVerifyEvent::MetadataPending
                                        }
                                    }
                                    Ok(Err(err)) => QBitVerifyEvent::RemoteError(err),
                                }
                            }
                        };
                    next_effect = machine.apply(event);
                }
                QBitVerifyEffect::SetFilePriorityZero { hash, ids, delay } => {
                    let prio_deadline = *file_prio_deadline.get_or_insert_with(|| {
                        tokio::time::Instant::now() + self.config.magnet_metadata_timeout
                    });
                    let event =
                        match Self::wait_poll_budget(prio_deadline, &mut poll_delay, delay).await {
                            None => QBitVerifyEvent::MetadataTimedOut {
                                timeout: self.config.magnet_metadata_timeout,
                            },
                            Some(budget) => match tokio::time::timeout(
                                budget,
                                self.try_set_file_priority(&hash, &ids, 0),
                            )
                            .await
                            {
                                Err(_) => QBitVerifyEvent::MetadataTimedOut {
                                    timeout: self.config.magnet_metadata_timeout,
                                },
                                Ok(Ok(true)) => QBitVerifyEvent::FilePrioApplied,
                                Ok(Ok(false)) => {
                                    if tokio::time::Instant::now() >= prio_deadline {
                                        QBitVerifyEvent::MetadataTimedOut {
                                            timeout: self.config.magnet_metadata_timeout,
                                        }
                                    } else {
                                        QBitVerifyEvent::FilePrioPending
                                    }
                                }
                                Ok(Err(err)) => QBitVerifyEvent::RemoteError(err),
                            },
                        };
                    next_effect = machine.apply(event);
                }
                QBitVerifyEffect::StartTorrent { hash } => {
                    let event = match self.start_torrent(&hash).await {
                        Ok(()) => QBitVerifyEvent::Resumed,
                        Err(err) => QBitVerifyEvent::RemoteError(err),
                    };
                    next_effect = machine.apply(event);
                }
                QBitVerifyEffect::DeleteRemoteTorrent { hash, delete_files } => {
                    let event = match self.delete_torrent(&hash, delete_files).await {
                        Ok(()) | Err(ExtensionError::NotFound { .. }) => {
                            QBitVerifyEvent::CleanupSucceeded
                        }
                        Err(err) => QBitVerifyEvent::CleanupFailed(err),
                    };
                    next_effect = machine.apply(event);
                }
            }
        }

        match machine.into_state() {
            QBitVerifyState::Active { hash } => Ok(hash),
            QBitVerifyState::Rejected {
                reason,
                cleanup_error: None,
                ..
            } => Err(DownloadError::InvalidPayload(reason)),
            QBitVerifyState::Rejected {
                reason,
                hash: Some(hash),
                cleanup_error: Some(cleanup_error),
            } => Err(DownloadError::InvalidPayloadCleanupFailed {
                rejection: reason,
                hash,
                cleanup_error,
            }),
            QBitVerifyState::Rejected { reason, .. } => Err(DownloadError::InvalidPayload(reason)),
            QBitVerifyState::Failed(err) => Err(DownloadError::Extension(err)),
            other => Err(DownloadError::Extension(ExtensionError::Internal {
                message: format!("unexpected qbittorrent verification state: {other:?}"),
            })),
        }
    }

    pub async fn verify_existing_torrent(
        &self,
        hash: &str,
        expectation: PayloadExpectation,
    ) -> DownloadResult<String> {
        let normalized = normalize_infohash_hex(hash).ok_or_else(|| {
            DownloadError::Extension(ExtensionError::InvalidInput {
                message: format!("invalid qbittorrent info-hash `{hash}` for verification"),
            })
        })?;
        let machine = QBitVerifyMachine::new(expectation, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES);
        self.drive_verify_machine(
            machine,
            QBitVerifyEvent::MagnetSubmittedPaused { hash: normalized },
        )
        .await
    }

    pub async fn add_magnet_verified(
        &self,
        magnet_uri: &str,
        expected_hash: Option<&str>,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
        expectation: PayloadExpectation,
    ) -> DownloadResult<String> {
        let magnet_hash = resolve_magnet_hash(magnet_uri, expected_hash)?;

        let machine = QBitVerifyMachine::new(expectation, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES);
        match self
            .post_magnet_raw(magnet_uri, save_dir, sequential, policy, true)
            .await
        {
            Ok(()) => {
                self.drive_verify_machine(
                    machine,
                    QBitVerifyEvent::MagnetSubmittedPaused { hash: magnet_hash },
                )
                .await
            }
            Err(err) => {
                self.drive_verify_machine(machine, QBitVerifyEvent::SubmitFailed(err))
                    .await
            }
        }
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
        self.add_magnet_verified(
            magnet_uri,
            None,
            save_dir,
            sequential,
            policy,
            PayloadExpectation::AnyVideo,
        )
        .await
        .map(|_| ())
        .map_err(DownloadError::into_extension_error)
    }

    pub async fn add_torrent_bytes_verified(
        &self,
        filename: &str,
        torrent_bytes: Vec<u8>,
        save_dir: Option<&str>,
        sequential: bool,
        policy: SeedingPolicy,
        expectation: PayloadExpectation,
    ) -> DownloadResult<String> {
        let machine = QBitVerifyMachine::new(expectation, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES);
        let inspected = match inspect_torrent_bytes_detailed(
            &torrent_bytes,
            expectation,
            DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
        ) {
            Ok(inspected) => inspected,
            Err(rej) => {
                return self
                    .drive_verify_machine(machine, QBitVerifyEvent::PreSubmitRejected(rej))
                    .await;
            }
        };

        let needs_deselection = !inspected.unselected_ids.is_empty();
        match self
            .post_torrent_bytes_raw(
                filename,
                torrent_bytes,
                save_dir,
                sequential,
                policy,
                needs_deselection,
            )
            .await
        {
            Ok(()) if !needs_deselection => {
                self.drive_verify_machine(
                    machine,
                    QBitVerifyEvent::TorrentSubmittedActive {
                        hash: inspected.info_hash,
                    },
                )
                .await
            }
            Ok(()) => {
                self.drive_verify_machine(
                    machine,
                    QBitVerifyEvent::TorrentSubmittedPaused {
                        hash: inspected.info_hash,
                        unselected_ids: inspected.unselected_ids,
                    },
                )
                .await
            }
            Err(err) => {
                self.drive_verify_machine(machine, QBitVerifyEvent::SubmitFailed(err))
                    .await
            }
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
        self.add_torrent_bytes_verified(
            filename,
            torrent_bytes,
            save_dir,
            sequential,
            policy,
            PayloadExpectation::AnyVideo,
        )
        .await
        .map(|_| ())
        .map_err(DownloadError::into_extension_error)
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
    pub async fn submit_request_verified(
        &self,
        request: &DownloadRequest,
        torrent_bytes: Option<Vec<u8>>,
        policy: SeedingPolicy,
        expectation: PayloadExpectation,
    ) -> DownloadResult<DownloadItem> {
        let save_dir = request.save_dir.as_deref();
        let verified_hash = if let Some(bytes) = torrent_bytes {
            self.add_torrent_bytes_verified(
                &request.title,
                bytes,
                save_dir,
                request.sequential,
                policy,
                expectation,
            )
            .await?
        } else if let Some(magnet) = &request.magnet_uri {
            self.add_magnet_verified(
                magnet,
                request.info_hash.as_deref(),
                save_dir,
                request.sequential,
                policy,
                expectation,
            )
            .await?
        } else if let Some(torrent_url) = &request.torrent_url {
            if torrent_url.trim_start().starts_with("magnet:") {
                self.add_magnet_verified(
                    torrent_url,
                    request.info_hash.as_deref(),
                    save_dir,
                    request.sequential,
                    policy,
                    expectation,
                )
                .await?
            } else {
                let bytes = self.fetch_torrent_bytes(torrent_url).await?;
                self.add_torrent_bytes_verified(
                    &request.title,
                    bytes,
                    save_dir,
                    request.sequential,
                    policy,
                    expectation,
                )
                .await?
            }
        } else if let Some(hash) = &request.info_hash {
            self.add_magnet_verified(
                &magnet_from_infohash(hash),
                Some(hash.as_str()),
                save_dir,
                request.sequential,
                policy,
                expectation,
            )
            .await?
        } else {
            return Err(DownloadError::Extension(ExtensionError::InvalidInput {
                message: "download request requires magnet_uri, torrent_url, or info_hash"
                    .to_owned(),
            }));
        };

        if let Ok(infos) = self.torrents_info(Some(&verified_hash)).await
            && let Some(found) = infos.first()
        {
            return Ok(Self::info_to_download_item(found));
        }

        Ok(DownloadItem {
            id: verified_hash,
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

    pub async fn submit_with_policy(
        &self,
        request: &DownloadRequest,
        policy: SeedingPolicy,
    ) -> Result<DownloadItem, ExtensionError> {
        self.submit_request_verified(request, None, policy, PayloadExpectation::AnyVideo)
            .await
            .map_err(DownloadError::into_extension_error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PendingCleanupOutcome {
    Rejected(PayloadRejection),
    Failed(ExtensionError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QBitVerifyState {
    PendingSubmit,
    AwaitingMetadata {
        hash: String,
    },
    DeselectingFiles {
        hash: String,
        unselected_ids: Vec<u64>,
    },
    Resuming {
        hash: String,
    },
    CleaningUp {
        hash: String,
        outcome: PendingCleanupOutcome,
    },
    Active {
        hash: String,
    },
    Rejected {
        reason: PayloadRejection,
        hash: Option<String>,
        cleanup_error: Option<String>,
    },
    Failed(ExtensionError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QBitVerifyEvent {
    PreSubmitRejected(PayloadRejection),
    TorrentSubmittedActive {
        hash: String,
    },
    TorrentSubmittedPaused {
        hash: String,
        unselected_ids: Vec<u64>,
    },
    MagnetSubmittedPaused {
        hash: String,
    },
    SubmitFailed(ExtensionError),
    MetadataPending,
    MetadataResolved {
        files: Vec<TorrentFileEntry>,
    },
    MetadataTimedOut {
        timeout: Duration,
    },
    FilePrioPending,
    FilePrioApplied,
    Resumed,
    RemoteError(ExtensionError),
    CleanupSucceeded,
    CleanupFailed(ExtensionError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QBitVerifyEffect {
    PollFiles {
        hash: String,
        delay: bool,
    },
    SetFilePriorityZero {
        hash: String,
        ids: Vec<u64>,
        delay: bool,
    },
    StartTorrent {
        hash: String,
    },
    DeleteRemoteTorrent {
        hash: String,
        delete_files: bool,
    },
}

pub(crate) struct QBitVerifyMachine {
    state: QBitVerifyState,
    expectation: PayloadExpectation,
    min_large_pack_video_bytes: u64,
}

impl QBitVerifyMachine {
    pub(crate) fn new(expectation: PayloadExpectation, min_large_pack_video_bytes: u64) -> Self {
        Self {
            state: QBitVerifyState::PendingSubmit,
            expectation,
            min_large_pack_video_bytes,
        }
    }

    pub(crate) fn into_state(self) -> QBitVerifyState {
        self.state
    }

    fn transition_after_selection(
        &mut self,
        hash: String,
        unselected_ids: Vec<u64>,
    ) -> QBitVerifyEffect {
        if unselected_ids.is_empty() {
            self.state = QBitVerifyState::Resuming { hash: hash.clone() };
            QBitVerifyEffect::StartTorrent { hash }
        } else {
            self.state = QBitVerifyState::DeselectingFiles {
                hash: hash.clone(),
                unselected_ids: unselected_ids.clone(),
            };
            QBitVerifyEffect::SetFilePriorityZero {
                hash,
                ids: unselected_ids,
                delay: false,
            }
        }
    }

    fn start_cleanup(&mut self, hash: String, outcome: PendingCleanupOutcome) -> QBitVerifyEffect {
        self.state = QBitVerifyState::CleaningUp {
            hash: hash.clone(),
            outcome,
        };
        QBitVerifyEffect::DeleteRemoteTorrent {
            hash,
            delete_files: true,
        }
    }

    pub(crate) fn apply(&mut self, event: QBitVerifyEvent) -> Option<QBitVerifyEffect> {
        let prev = std::mem::replace(&mut self.state, QBitVerifyState::PendingSubmit);
        match (prev, event) {
            (QBitVerifyState::PendingSubmit, QBitVerifyEvent::PreSubmitRejected(reason)) => {
                self.state = QBitVerifyState::Rejected {
                    reason,
                    hash: None,
                    cleanup_error: None,
                };
                None
            }
            (QBitVerifyState::PendingSubmit, QBitVerifyEvent::TorrentSubmittedActive { hash }) => {
                self.state = QBitVerifyState::Active { hash };
                None
            }
            (
                QBitVerifyState::PendingSubmit,
                QBitVerifyEvent::TorrentSubmittedPaused {
                    hash,
                    unselected_ids,
                },
            ) => Some(self.transition_after_selection(hash, unselected_ids)),
            (QBitVerifyState::PendingSubmit, QBitVerifyEvent::MagnetSubmittedPaused { hash }) => {
                self.state = QBitVerifyState::AwaitingMetadata { hash: hash.clone() };
                Some(QBitVerifyEffect::PollFiles { hash, delay: false })
            }
            (QBitVerifyState::PendingSubmit, QBitVerifyEvent::SubmitFailed(err)) => {
                self.state = QBitVerifyState::Failed(err);
                None
            }
            (QBitVerifyState::AwaitingMetadata { hash }, QBitVerifyEvent::MetadataPending) => {
                self.state = QBitVerifyState::AwaitingMetadata { hash: hash.clone() };
                Some(QBitVerifyEffect::PollFiles { hash, delay: true })
            }
            (
                QBitVerifyState::AwaitingMetadata { hash },
                QBitVerifyEvent::MetadataResolved { files },
            ) => match inspect_torrent_files(
                &files,
                self.expectation,
                self.min_large_pack_video_bytes,
            ) {
                Ok(selected_ids) => {
                    let unselected_ids = unselected_file_ids(&files, &selected_ids);
                    Some(self.transition_after_selection(hash, unselected_ids))
                }
                Err(rej) => Some(self.start_cleanup(hash, PendingCleanupOutcome::Rejected(rej))),
            },
            (
                QBitVerifyState::AwaitingMetadata { hash },
                QBitVerifyEvent::MetadataTimedOut { timeout },
            ) => Some(self.start_cleanup(
                hash,
                PendingCleanupOutcome::Failed(ExtensionError::Unavailable {
                    message: format!(
                        "qbittorrent magnet metadata resolution timed out after {}ms",
                        timeout.as_millis()
                    ),
                }),
            )),
            (
                QBitVerifyState::DeselectingFiles {
                    hash,
                    unselected_ids,
                },
                QBitVerifyEvent::FilePrioPending,
            ) => {
                self.state = QBitVerifyState::DeselectingFiles {
                    hash: hash.clone(),
                    unselected_ids: unselected_ids.clone(),
                };
                Some(QBitVerifyEffect::SetFilePriorityZero {
                    hash,
                    ids: unselected_ids,
                    delay: true,
                })
            }
            (
                QBitVerifyState::DeselectingFiles { hash, .. },
                QBitVerifyEvent::MetadataTimedOut { timeout },
            ) => Some(self.start_cleanup(
                hash,
                PendingCleanupOutcome::Failed(ExtensionError::Unavailable {
                    message: format!(
                        "qbittorrent file priority update timed out after {}ms",
                        timeout.as_millis()
                    ),
                }),
            )),
            (QBitVerifyState::DeselectingFiles { hash, .. }, QBitVerifyEvent::FilePrioApplied) => {
                self.state = QBitVerifyState::Resuming { hash: hash.clone() };
                Some(QBitVerifyEffect::StartTorrent { hash })
            }
            (QBitVerifyState::Resuming { hash }, QBitVerifyEvent::Resumed) => {
                self.state = QBitVerifyState::Active { hash };
                None
            }
            (
                QBitVerifyState::AwaitingMetadata { hash }
                | QBitVerifyState::DeselectingFiles { hash, .. }
                | QBitVerifyState::Resuming { hash },
                QBitVerifyEvent::RemoteError(err),
            ) => Some(self.start_cleanup(hash, PendingCleanupOutcome::Failed(err))),
            (QBitVerifyState::CleaningUp { hash, outcome }, QBitVerifyEvent::CleanupSucceeded) => {
                self.state = match outcome {
                    PendingCleanupOutcome::Rejected(reason) => QBitVerifyState::Rejected {
                        reason,
                        hash: Some(hash),
                        cleanup_error: None,
                    },
                    PendingCleanupOutcome::Failed(err) => QBitVerifyState::Failed(err),
                };
                None
            }
            (
                QBitVerifyState::CleaningUp { hash, outcome },
                QBitVerifyEvent::CleanupFailed(cleanup_err),
            ) => {
                self.state = match outcome {
                    PendingCleanupOutcome::Rejected(reason) => QBitVerifyState::Rejected {
                        reason,
                        hash: Some(hash),
                        cleanup_error: Some(cleanup_err.to_string()),
                    },
                    PendingCleanupOutcome::Failed(err) => {
                        QBitVerifyState::Failed(ExtensionError::Unavailable {
                            message: format!(
                                "{err} (remote cleanup failed for {hash}: {cleanup_err})"
                            ),
                        })
                    }
                };
                None
            }
            (other_state, unexpected) => {
                let err = ExtensionError::Internal {
                    message: format!(
                        "invalid qbittorrent verification transition from {other_state:?} on {unexpected:?}"
                    ),
                };
                match other_state {
                    QBitVerifyState::AwaitingMetadata { hash }
                    | QBitVerifyState::DeselectingFiles { hash, .. }
                    | QBitVerifyState::Resuming { hash } => {
                        Some(self.start_cleanup(hash, PendingCleanupOutcome::Failed(err)))
                    }
                    _ => {
                        self.state = QBitVerifyState::Failed(err);
                        None
                    }
                }
            }
        }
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
