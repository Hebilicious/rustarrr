use std::collections::HashMap;
use std::fmt;
use std::io::SeekFrom;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use librqbit::api::TorrentIdOrHash;
use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerMode,
    ListenerOptions, ManagedTorrent, Session, SessionOptions, SessionPersistenceConfig,
    TorrentStatsState,
};
use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState, ExtensionError,
};
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio::sync::RwLock;

use crate::error::{DownloadError, DownloadResult};
use crate::http::{magnet_from_infohash, progress_bps};
use crate::payload::{
    DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, PayloadExpectation, inspect_torrent_bytes,
    inspect_validated_torrent_info,
};
use crate::seeding::SeedingPolicy;

pub trait AsyncReadSeek: AsyncRead + AsyncSeek + Unpin + Send {}
impl<T: AsyncRead + AsyncSeek + Unpin + Send> AsyncReadSeek for T {}

pub struct SequentialFileStream {
    inner: Pin<Box<dyn AsyncReadSeek>>,
    file_len: u64,
    info_hash: String,
    file_id: usize,
}

impl SequentialFileStream {
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    pub fn info_hash(&self) -> &str {
        &self.info_hash
    }

    pub fn file_id(&self) -> usize {
        self.file_id
    }
}

impl AsyncRead for SequentialFileStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.inner.as_mut().poll_read(cx, buf)
    }
}

impl AsyncSeek for SequentialFileStream {
    fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> std::io::Result<()> {
        self.inner.as_mut().start_seek(position)
    }

    fn poll_complete(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<u64>> {
        self.inner.as_mut().poll_complete(cx)
    }
}

#[derive(Debug, Clone)]
pub struct BitTorrentConfig {
    pub id: String,
    pub download_dir: PathBuf,
    pub listen_addr: Option<SocketAddr>,
    pub disable_dht: bool,
    pub disable_trackers: bool,
    pub disable_local_service_discovery: bool,
    pub upload_limit_bps: Option<u32>,
    pub download_limit_bps: Option<u32>,
    pub seeding_policy: SeedingPolicy,
    pub persistence_dir: Option<PathBuf>,
    pub fastresume: bool,
    pub initial_peers: Vec<SocketAddr>,
    pub magnet_resolve_timeout: Duration,
    pub min_video_bytes_for_large_pack: u64,
}

impl BitTorrentConfig {
    pub fn new(download_dir: impl Into<PathBuf>) -> Self {
        Self {
            id: "bittorrent".to_owned(),
            download_dir: download_dir.into(),
            listen_addr: None,
            disable_dht: false,
            disable_trackers: false,
            disable_local_service_discovery: false,
            upload_limit_bps: None,
            download_limit_bps: None,
            seeding_policy: SeedingPolicy::default(),
            persistence_dir: None,
            fastresume: false,
            initial_peers: Vec::new(),
            magnet_resolve_timeout: Duration::from_secs(60),
            min_video_bytes_for_large_pack: DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
        }
    }

    pub fn with_min_video_bytes_for_large_pack(mut self, bytes: u64) -> Self {
        self.min_video_bytes_for_large_pack = bytes;
        self
    }

    pub fn with_magnet_resolve_timeout(mut self, timeout: Duration) -> Self {
        self.magnet_resolve_timeout = timeout.max(Duration::from_millis(50));
        self
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_listen_addr(mut self, addr: SocketAddr) -> Self {
        self.listen_addr = Some(addr);
        self
    }

    pub fn with_disable_dht(mut self, disable: bool) -> Self {
        self.disable_dht = disable;
        self
    }

    pub fn with_disable_trackers(mut self, disable: bool) -> Self {
        self.disable_trackers = disable;
        self
    }

    pub fn with_disable_lsd(mut self, disable: bool) -> Self {
        self.disable_local_service_discovery = disable;
        self
    }

    pub fn with_speed_limits(mut self, download_bps: Option<u32>, upload_bps: Option<u32>) -> Self {
        self.download_limit_bps = download_bps;
        self.upload_limit_bps = upload_bps;
        self
    }

    pub fn with_seeding_policy(mut self, policy: SeedingPolicy) -> Self {
        self.seeding_policy = policy;
        self
    }

    pub fn with_persistence_dir(mut self, dir: impl Into<PathBuf>, fastresume: bool) -> Self {
        self.persistence_dir = Some(dir.into());
        self.fastresume = fastresume;
        self
    }

    pub fn with_initial_peers(mut self, peers: Vec<SocketAddr>) -> Self {
        self.initial_peers = peers;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitTorrentSnapshot {
    pub item: DownloadItem,
    pub info_hash: String,
    pub uploaded_bytes: u64,
    pub total_bytes: u64,
    pub finished: bool,
    pub paused: bool,
    pub seeding_elapsed_secs: u64,
    pub output_folder: PathBuf,
    pub file_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedingEnforcementResult {
    InProgress,
    RemovedForMove {
        output_path: Option<String>,
    },
    SeedingTargetReached {
        output_path: Option<String>,
        uploaded_bytes: u64,
    },
    StillSeeding {
        uploaded_bytes: u64,
        seeding_elapsed_secs: u64,
    },
}

pub struct BitTorrentClient {
    config: BitTorrentConfig,
    session: Arc<Session>,
    completed_at: RwLock<HashMap<String, Instant>>,
}

impl fmt::Debug for BitTorrentClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitTorrentClient")
            .field("config", &self.config)
            .field("listen_addr", &self.session.listen_addr())
            .finish()
    }
}

impl BitTorrentClient {
    pub async fn new(config: BitTorrentConfig) -> DownloadResult<Self> {
        tokio::fs::create_dir_all(&config.download_dir)
            .await
            .map_err(|e| DownloadError::Io(format!("failed creating download dir: {e}")))?;

        let listen = config.listen_addr.map(|addr| ListenerOptions {
            mode: ListenerMode::TcpOnly,
            listen_addr: addr,
            enable_upnp_port_forwarding: false,
            ipv4_only: addr.is_ipv4(),
            ..Default::default()
        });

        let dht = if config.disable_dht {
            None
        } else {
            Some(DhtSessionConfig {
                persistence: None,
                ..Default::default()
            })
        };

        let persistence = config
            .persistence_dir
            .clone()
            .map(|dir| SessionPersistenceConfig::Json { folder: Some(dir) });

        let opts = SessionOptions {
            dht,
            disable_trackers: config.disable_trackers,
            fastresume: config.fastresume,
            persistence,
            listen,
            ratelimits: LimitsConfig {
                upload_bps: config.upload_limit_bps.and_then(NonZeroU32::new),
                download_bps: config.download_limit_bps.and_then(NonZeroU32::new),
            },
            disable_local_service_discovery: config.disable_local_service_discovery,
            ipv4_only: config.listen_addr.is_some_and(|addr| addr.is_ipv4()),
            ..Default::default()
        };

        let session = Session::new_with_opts(config.download_dir.clone(), opts)
            .await
            .map_err(|e| DownloadError::Io(format!("failed starting librqbit session: {e:#}")))?;

        Ok(Self {
            config,
            session,
            completed_at: RwLock::new(HashMap::new()),
        })
    }

    pub fn config(&self) -> &BitTorrentConfig {
        &self.config
    }

    pub fn session(&self) -> &Arc<Session> {
        &self.session
    }

    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.listen_addr()
    }

    pub fn set_speed_limits(&self, download_bps: Option<u32>, upload_bps: Option<u32>) {
        self.session
            .ratelimits
            .set_download_bps(download_bps.and_then(NonZeroU32::new));
        self.session
            .ratelimits
            .set_upload_bps(upload_bps.and_then(NonZeroU32::new));
    }

    pub fn speed_limits(&self) -> (Option<u32>, Option<u32>) {
        (
            self.session
                .ratelimits
                .get_download_bps()
                .map(NonZeroU32::get),
            self.session
                .ratelimits
                .get_upload_bps()
                .map(NonZeroU32::get),
        )
    }

    fn parse_id(id: &str) -> Result<TorrentIdOrHash, ExtensionError> {
        TorrentIdOrHash::parse(id.trim()).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid torrent id or hash `{id}`: {e}"),
        })
    }

    pub fn get_handle(&self, id: &str) -> Option<Arc<ManagedTorrent>> {
        let parsed = Self::parse_id(id).ok()?;
        self.session.get(parsed)
    }

    fn build_add_options(
        &self,
        save_dir: Option<&str>,
        extra_peers: Option<Vec<SocketAddr>>,
    ) -> AddTorrentOptions {
        let mut peers = self.config.initial_peers.clone();
        if let Some(extra) = extra_peers {
            for p in extra {
                if !peers.contains(&p) {
                    peers.push(p);
                }
            }
        }
        AddTorrentOptions {
            overwrite: true,
            output_folder: save_dir.map(str::to_owned),
            disable_trackers: self.config.disable_trackers,
            initial_peers: (!peers.is_empty()).then_some(peers),
            ..Default::default()
        }
    }

    pub async fn submit_torrent_bytes_verified(
        &self,
        bytes: Bytes,
        save_dir: Option<&str>,
        extra_peers: Option<Vec<SocketAddr>>,
        expectation: PayloadExpectation,
    ) -> DownloadResult<DownloadItem> {
        let verified = inspect_torrent_bytes(
            &bytes,
            expectation,
            self.config.min_video_bytes_for_large_pack,
        )?;
        let mut opts = self.build_add_options(save_dir, extra_peers);
        opts.only_files = Some(
            verified
                .selected_file_ids
                .into_iter()
                .map(|id| id as usize)
                .collect(),
        );
        let resp = self
            .session
            .add_torrent(AddTorrent::from_bytes(bytes), Some(opts))
            .await
            .map_err(|e| {
                DownloadError::Extension(ExtensionError::Unavailable {
                    message: format!("failed adding torrent bytes to librqbit: {e:#}"),
                })
            })?;
        let handle = resp.into_handle().ok_or_else(|| {
            DownloadError::Extension(ExtensionError::Internal {
                message: "librqbit returned list-only response unexpectedly".to_owned(),
            })
        })?;
        Ok(self.handle_to_download_item(&handle))
    }

    pub async fn submit_torrent_bytes(
        &self,
        bytes: Bytes,
        save_dir: Option<&str>,
        extra_peers: Option<Vec<SocketAddr>>,
    ) -> Result<DownloadItem, ExtensionError> {
        self.submit_torrent_bytes_verified(
            bytes,
            save_dir,
            extra_peers,
            PayloadExpectation::AnyVideo,
        )
        .await
        .map_err(download_err_to_extension)
    }

    pub async fn submit_magnet_verified(
        &self,
        magnet: &str,
        save_dir: Option<&str>,
        extra_peers: Option<Vec<SocketAddr>>,
        expectation: PayloadExpectation,
    ) -> DownloadResult<DownloadItem> {
        let mut list_opts = self.build_add_options(save_dir, extra_peers.clone());
        list_opts.list_only = true;
        let timeout = self.config.magnet_resolve_timeout;
        let resp = tokio::time::timeout(
            timeout,
            self.session
                .add_torrent(AddTorrent::from_url(magnet), Some(list_opts)),
        )
        .await
        .map_err(|_| {
            DownloadError::Extension(ExtensionError::Unavailable {
                message: format!(
                    "magnet metadata resolution timed out after {}ms",
                    timeout.as_millis()
                ),
            })
        })?
        .map_err(|e| {
            DownloadError::Extension(ExtensionError::Unavailable {
                message: format!("failed adding magnet to librqbit: {e:#}"),
            })
        })?;

        let listed = match resp {
            AddTorrentResponse::ListOnly(listed) => listed,
            AddTorrentResponse::Added(_, handle)
            | AddTorrentResponse::AlreadyManaged(_, handle) => {
                return Ok(self.handle_to_download_item(&handle));
            }
        };

        let verified = inspect_validated_torrent_info(
            &listed.info,
            expectation,
            self.config.min_video_bytes_for_large_pack,
        )?;

        let mut merged_peers = extra_peers.unwrap_or_default();
        for peer in listed.seen_peers {
            if !merged_peers.contains(&peer) {
                merged_peers.push(peer);
            }
        }
        let mut add_opts = self.build_add_options(save_dir, Some(merged_peers));
        add_opts.only_files = Some(
            verified
                .selected_file_ids
                .into_iter()
                .map(|id| id as usize)
                .collect(),
        );
        let added = self
            .session
            .add_torrent(AddTorrent::from_bytes(listed.torrent_bytes), Some(add_opts))
            .await
            .map_err(|e| {
                DownloadError::Extension(ExtensionError::Unavailable {
                    message: format!("failed adding verified magnet torrent to librqbit: {e:#}"),
                })
            })?;
        let handle = added.into_handle().ok_or_else(|| {
            DownloadError::Extension(ExtensionError::Internal {
                message: "librqbit returned list-only response unexpectedly".to_owned(),
            })
        })?;
        Ok(self.handle_to_download_item(&handle))
    }

    pub async fn submit_magnet(
        &self,
        magnet: &str,
        save_dir: Option<&str>,
        extra_peers: Option<Vec<SocketAddr>>,
    ) -> Result<DownloadItem, ExtensionError> {
        self.submit_magnet_verified(magnet, save_dir, extra_peers, PayloadExpectation::AnyVideo)
            .await
            .map_err(download_err_to_extension)
    }

    pub async fn submit_request_verified(
        &self,
        request: &DownloadRequest,
        torrent_bytes: Option<Bytes>,
        expectation: PayloadExpectation,
    ) -> DownloadResult<DownloadItem> {
        let save_dir = request.save_dir.as_deref();
        if let Some(bytes) = torrent_bytes {
            return self
                .submit_torrent_bytes_verified(bytes, save_dir, None, expectation)
                .await;
        }
        if let Some(magnet) = &request.magnet_uri {
            return self
                .submit_magnet_verified(magnet, save_dir, None, expectation)
                .await;
        }
        if let Some(torrent_url) = &request.torrent_url {
            if let Some(local_path) = torrent_url.strip_prefix("file://") {
                let bytes = tokio::fs::read(local_path).await.map_err(|e| {
                    DownloadError::Io(format!("failed reading local torrent file: {e}"))
                })?;
                return self
                    .submit_torrent_bytes_verified(Bytes::from(bytes), save_dir, None, expectation)
                    .await;
            }
            if !torrent_url.starts_with("http://")
                && !torrent_url.starts_with("https://")
                && Path::new(torrent_url).exists()
            {
                let bytes = tokio::fs::read(torrent_url).await.map_err(|e| {
                    DownloadError::Io(format!("failed reading local torrent path: {e}"))
                })?;
                return self
                    .submit_torrent_bytes_verified(Bytes::from(bytes), save_dir, None, expectation)
                    .await;
            }
            return self
                .submit_magnet_verified(torrent_url, save_dir, None, expectation)
                .await;
        }
        if let Some(hash) = &request.info_hash {
            return self
                .submit_magnet_verified(&magnet_from_infohash(hash), save_dir, None, expectation)
                .await;
        }
        Err(DownloadError::Extension(ExtensionError::InvalidInput {
            message: "download request requires magnet_uri, torrent_url, or info_hash".to_owned(),
        }))
    }

    pub async fn inspect_torrent(&self, id: &str) -> Result<BitTorrentSnapshot, ExtensionError> {
        let handle = self
            .get_handle(id)
            .ok_or_else(|| ExtensionError::NotFound {
                message: format!("bittorrent torrent `{id}` not found"),
            })?;
        let info_hash = handle.info_hash().as_string();
        let stats = handle.stats();

        let seeding_elapsed_secs = if stats.finished {
            let mut map = self.completed_at.write().await;
            let started = *map.entry(info_hash.clone()).or_insert_with(Instant::now);
            started.elapsed().as_secs()
        } else {
            0
        };

        let output_folder = handle.output_folder().to_path_buf();
        let file_paths = handle
            .with_metadata(|meta| {
                meta.file_infos
                    .iter()
                    .filter(|fi| !fi.attrs.padding)
                    .map(|fi| output_folder.join(&fi.relative_filename))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let paused = matches!(
            stats.state,
            TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }
        );

        let item = self.handle_to_download_item(&handle);
        Ok(BitTorrentSnapshot {
            item,
            info_hash,
            uploaded_bytes: stats.uploaded_bytes,
            total_bytes: stats.total_bytes,
            finished: stats.finished,
            paused,
            seeding_elapsed_secs,
            output_folder,
            file_paths,
        })
    }

    pub async fn enforce_seeding_policy(
        &self,
        id: &str,
        policy: SeedingPolicy,
    ) -> Result<SeedingEnforcementResult, ExtensionError> {
        let snapshot = self.inspect_torrent(id).await?;
        if !snapshot.finished {
            return Ok(SeedingEnforcementResult::InProgress);
        }

        let output_path = snapshot.item.output_path.clone();
        if !policy.should_seed_after_complete() {
            self.remove_torrent(&snapshot.info_hash, false).await?;
            return Ok(SeedingEnforcementResult::RemovedForMove { output_path });
        }

        if policy.is_seeding_complete(
            snapshot.uploaded_bytes,
            snapshot.total_bytes,
            snapshot.seeding_elapsed_secs,
        ) {
            self.remove_torrent(&snapshot.info_hash, false).await?;
            return Ok(SeedingEnforcementResult::SeedingTargetReached {
                output_path,
                uploaded_bytes: snapshot.uploaded_bytes,
            });
        }

        Ok(SeedingEnforcementResult::StillSeeding {
            uploaded_bytes: snapshot.uploaded_bytes,
            seeding_elapsed_secs: snapshot.seeding_elapsed_secs,
        })
    }

    pub async fn open_file_stream(
        &self,
        id: &str,
        file_id: usize,
    ) -> Result<SequentialFileStream, ExtensionError> {
        let handle = self
            .get_handle(id)
            .ok_or_else(|| ExtensionError::NotFound {
                message: format!("bittorrent torrent `{id}` not found"),
            })?;
        let info_hash = handle.info_hash().as_string();
        let stream = handle
            .stream(file_id)
            .await
            .map_err(|e| ExtensionError::Unavailable {
                message: format!("failed opening sequential stream for file {file_id}: {e:#}"),
            })?;
        let file_len = stream.len();
        Ok(SequentialFileStream {
            inner: Box::pin(stream),
            file_len,
            info_hash,
            file_id,
        })
    }

    pub async fn pause_torrent(&self, id: &str) -> Result<(), ExtensionError> {
        let handle = self
            .get_handle(id)
            .ok_or_else(|| ExtensionError::NotFound {
                message: format!("bittorrent torrent `{id}` not found"),
            })?;
        self.session
            .pause(&handle)
            .await
            .map_err(|e| ExtensionError::Unavailable {
                message: format!("failed pausing torrent `{id}`: {e:#}"),
            })
    }

    pub async fn unpause_torrent(&self, id: &str) -> Result<(), ExtensionError> {
        let handle = self
            .get_handle(id)
            .ok_or_else(|| ExtensionError::NotFound {
                message: format!("bittorrent torrent `{id}` not found"),
            })?;
        self.session
            .unpause(&handle)
            .await
            .map_err(|e| ExtensionError::Unavailable {
                message: format!("failed unpausing torrent `{id}`: {e:#}"),
            })
    }

    pub async fn remove_torrent(&self, id: &str, delete_files: bool) -> Result<(), ExtensionError> {
        let parsed = Self::parse_id(id)?;
        let hash_to_clear = self.session.get(parsed).map(|h| h.info_hash().as_string());
        self.session
            .delete(parsed, delete_files)
            .await
            .map_err(|e| ExtensionError::Unavailable {
                message: format!("failed deleting torrent `{id}`: {e:#}"),
            })?;
        if let Some(hash) = hash_to_clear {
            self.completed_at.write().await.remove(&hash);
        }
        Ok(())
    }

    pub fn shutdown_now(&self) {
        self.session.cancellation_token().cancel();
    }

    pub async fn stop(&self) {
        self.session.stop().await;
    }

    fn handle_to_download_item(&self, handle: &ManagedTorrent) -> DownloadItem {
        let stats = handle.stats();
        let info_hash = handle.info_hash().as_string();
        let name = handle.name().unwrap_or_else(|| info_hash.clone());
        let output_folder = handle.output_folder();
        let output_path = handle
            .with_metadata(|meta| {
                let non_padding: Vec<&Path> = meta
                    .file_infos
                    .iter()
                    .filter(|fi| !fi.attrs.padding)
                    .map(|fi| fi.relative_filename.as_path())
                    .collect();
                if non_padding.len() == 1 {
                    output_folder
                        .join(non_padding[0])
                        .to_string_lossy()
                        .into_owned()
                } else {
                    output_folder.to_string_lossy().into_owned()
                }
            })
            .ok()
            .or_else(|| Some(output_folder.to_string_lossy().into_owned()));

        let state = match stats.state {
            TorrentStatsState::Error => DownloadState::Failed,
            TorrentStatsState::Initializing { paused: true } | TorrentStatsState::Paused => {
                if stats.finished {
                    DownloadState::Completed
                } else {
                    DownloadState::Paused
                }
            }
            TorrentStatsState::Initializing { paused: false } => DownloadState::Resolving,
            TorrentStatsState::Live => {
                if stats.finished {
                    if self.config.seeding_policy.should_seed_after_complete() {
                        DownloadState::Seeding
                    } else {
                        DownloadState::Completed
                    }
                } else {
                    DownloadState::Downloading
                }
            }
        };

        let (progress_bps, downloaded_bytes) = reported_download_progress(
            stats.state,
            stats.finished,
            stats.progress_bytes,
            stats.total_bytes,
        );

        DownloadItem {
            id: info_hash,
            protocol: DownloadProtocol::BitTorrent,
            name,
            state,
            progress_bps,
            total_bytes: stats.total_bytes,
            downloaded_bytes,
            output_path,
            error: stats.error,
        }
    }
}

fn download_err_to_extension(err: DownloadError) -> ExtensionError {
    match err {
        DownloadError::Extension(ext) => ext,
        DownloadError::InvalidPayload(rej) => ExtensionError::InvalidInput {
            message: format!("invalid payload: {rej}"),
        },
        other => ExtensionError::Unavailable {
            message: other.to_string(),
        },
    }
}

fn reported_download_progress(
    stats_state: TorrentStatsState,
    finished: bool,
    progress_bytes: u64,
    total_bytes: u64,
) -> (u16, u64) {
    if finished {
        return (10_000, progress_bytes);
    }
    if matches!(stats_state, TorrentStatsState::Initializing { .. }) {
        return (0, 0);
    }
    (progress_bps(progress_bytes, total_bytes), progress_bytes)
}

#[async_trait]
impl DownloadClient for BitTorrentClient {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn submit(&self, request: &DownloadRequest) -> Result<DownloadItem, ExtensionError> {
        self.submit_request_verified(request, None, PayloadExpectation::AnyVideo)
            .await
            .map_err(download_err_to_extension)
    }

    async fn list(&self) -> Result<Vec<DownloadItem>, ExtensionError> {
        let items = self.session.with_torrents(|iter| {
            iter.map(|(_, handle)| self.handle_to_download_item(handle))
                .collect::<Vec<_>>()
        });
        Ok(items)
    }

    async fn cancel(&self, id: &str, delete_files: bool) -> Result<(), ExtensionError> {
        self.remove_torrent(id, delete_files).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initializing_torrent_does_not_report_scan_progress_as_downloaded_bytes() {
        let (bps, bytes) = reported_download_progress(
            TorrentStatsState::Initializing { paused: false },
            false,
            276_445_467,
            276_445_467,
        );
        assert_eq!(bps, 0);
        assert_eq!(bytes, 0);

        let (live_bps, live_bytes) =
            reported_download_progress(TorrentStatsState::Live, false, 512, 1024);
        assert_eq!(live_bps, 5_000);
        assert_eq!(live_bytes, 512);
    }
}
