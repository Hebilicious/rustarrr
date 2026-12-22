use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, ExtensionError,
};
use rustarrr_store::{DownloadCheckpoint, MediaTarget, Store};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{Mutex, RwLock, watch};

use crate::bittorrent::BitTorrentClient;
use crate::error::{DownloadError, DownloadFailureCause, DownloadResult};
use crate::http::{
    disambiguate_filename, extract_infohash_from_magnet, magnet_from_infohash,
    normalize_infohash_hex,
};
use crate::machine::{DownloadMachine, MachineEffect, OrchestratorEvent, OrchestratorState};
use crate::payload::{
    DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, PayloadExpectation, inspect_torrent_bytes,
};
use crate::qbittorrent::{
    QBitRecoveryDisposition, QBittorrentClient, classify_qbit_recovery, is_qbit_completed,
    resolve_magnet_hash,
};
use crate::real_debrid::{RdTorrentPhase, RealDebridClient, classify_rd_info, inspect_rd_files};
use crate::seeding::SeedingPolicy;

#[derive(Debug, Clone)]
pub struct StartDownloadSpec {
    pub download_id: String,
    pub protocol: DownloadProtocol,
    pub request: DownloadRequest,
    pub torrent_bytes: Option<Vec<u8>>,
    pub seeding_policy: Option<SeedingPolicy>,
    pub payload_expectation: PayloadExpectation,
    pub release_id: Option<String>,
    pub target: Option<MediaTarget>,
}

impl StartDownloadSpec {
    pub fn new(
        download_id: impl Into<String>,
        protocol: DownloadProtocol,
        request: DownloadRequest,
    ) -> Self {
        Self {
            download_id: download_id.into(),
            protocol,
            request,
            torrent_bytes: None,
            seeding_policy: None,
            payload_expectation: PayloadExpectation::AnyVideo,
            release_id: None,
            target: None,
        }
    }

    pub fn with_torrent_bytes(mut self, bytes: Vec<u8>) -> Self {
        self.torrent_bytes = Some(bytes);
        self
    }

    pub fn with_seeding_policy(mut self, policy: SeedingPolicy) -> Self {
        self.seeding_policy = Some(policy);
        self
    }

    pub fn with_payload_expectation(mut self, expectation: PayloadExpectation) -> Self {
        self.payload_expectation = expectation;
        self
    }

    pub fn with_release_link(mut self, release_id: impl Into<String>, target: MediaTarget) -> Self {
        self.release_id = Some(release_id.into());
        self.target = Some(target);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedJobEnvelope {
    request: DownloadRequest,
    #[serde(default)]
    torrent_bytes_b64: Option<String>,
    seeding_policy: SeedingPolicy,
    #[serde(default)]
    payload_expectation: PayloadExpectation,
    #[serde(default)]
    magnet_conversion_polls: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadSnapshot {
    pub download_id: String,
    pub state: OrchestratorState,
    pub protocol: DownloadProtocol,
    pub external_id: Option<String>,
    pub rerouted_from: Option<DownloadProtocol>,
    pub failure_cause: Option<DownloadFailureCause>,
    pub output_path: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_bps: u16,
    pub imported: bool,
}

#[derive(Debug, Clone)]
struct ManagedJob {
    download_id: String,
    request: DownloadRequest,
    torrent_bytes: Option<Vec<u8>>,
    payload_expectation: PayloadExpectation,
    magnet_conversion_polls: u32,
    machine: DownloadMachine,
}

impl ManagedJob {
    fn validate_qbit_identity(&self) -> DownloadResult<()> {
        if let Some(bytes) = self.torrent_bytes.as_deref() {
            let _ = inspect_torrent_bytes(
                bytes,
                self.payload_expectation,
                DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
            )?;
            return Ok(());
        }
        if let Some(magnet) = self.request.magnet_uri.as_deref() {
            let _ = resolve_magnet_hash(magnet, self.request.info_hash.as_deref())?;
        } else if let Some(url) = self.request.torrent_url.as_deref()
            && url.trim_start().starts_with("magnet:")
        {
            let _ = resolve_magnet_hash(url, self.request.info_hash.as_deref())?;
        }
        Ok(())
    }

    fn expected_info_hash(&self) -> Option<String> {
        let bytes_hash = || {
            self.torrent_bytes.as_deref().and_then(|bytes| {
                librqbit::torrent_from_bytes(bytes)
                    .ok()
                    .map(|t| t.info_hash.as_string())
            })
        };
        let magnet_hash = || {
            self.request
                .magnet_uri
                .as_deref()
                .and_then(extract_infohash_from_magnet)
        };
        let url_magnet_hash = || {
            self.request
                .torrent_url
                .as_deref()
                .filter(|u| u.trim_start().starts_with("magnet:"))
                .and_then(extract_infohash_from_magnet)
        };
        let explicit_hash = || {
            self.request.info_hash.as_deref().and_then(|h| {
                normalize_infohash_hex(h).or_else(|| {
                    let trimmed = h.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
                })
            })
        };

        match self.machine.protocol() {
            DownloadProtocol::QBittorrent => {
                if self.torrent_bytes.is_some() {
                    bytes_hash()
                } else {
                    magnet_hash()
                        .or_else(url_magnet_hash)
                        .or_else(explicit_hash)
                }
            }
            DownloadProtocol::RealDebrid | DownloadProtocol::BitTorrent => {
                explicit_hash().or_else(magnet_hash).or_else(bytes_hash)
            }
        }
    }

    fn to_snapshot(&self) -> DownloadSnapshot {
        DownloadSnapshot {
            download_id: self.download_id.clone(),
            state: self.machine.state(),
            protocol: self.machine.protocol(),
            external_id: self.machine.external_id().map(str::to_owned),
            rerouted_from: self.machine.rerouted_from(),
            failure_cause: self.machine.failure_cause().cloned(),
            output_path: self.machine.output_path().map(str::to_owned),
            downloaded_bytes: self.machine.downloaded_bytes(),
            total_bytes: self.machine.total_bytes(),
            progress_bps: self.machine.progress_bps(),
            imported: self.machine.imported(),
        }
    }

    fn to_checkpoint(&self) -> DownloadResult<DownloadCheckpoint> {
        let envelope = PersistedJobEnvelope {
            request: self.request.clone(),
            torrent_bytes_b64: self.torrent_bytes.as_ref().map(|b| BASE64.encode(b)),
            seeding_policy: self.machine.seeding_policy(),
            payload_expectation: self.payload_expectation,
            magnet_conversion_polls: self.magnet_conversion_polls,
        };
        let request_json = serde_json::to_value(&envelope)
            .map_err(|e| DownloadError::Serialization(e.to_string()))?;
        let failure_cause_json = self
            .machine
            .failure_cause()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|e| DownloadError::Serialization(e.to_string()))?;

        let item = DownloadItem {
            id: self.download_id.clone(),
            protocol: self.machine.protocol(),
            name: self.request.title.clone(),
            state: self.machine.state().to_domain_state(),
            progress_bps: self.machine.progress_bps(),
            total_bytes: self.machine.total_bytes(),
            downloaded_bytes: self.machine.downloaded_bytes(),
            output_path: self.machine.output_path().map(str::to_owned),
            error: self.machine.failure_cause().map(ToString::to_string),
        };

        Ok(DownloadCheckpoint {
            item,
            imported: self.machine.imported(),
            external_id: self.machine.external_id().map(str::to_owned),
            orchestrator_state: Some(self.machine.state().as_str().to_owned()),
            failure_cause: failure_cause_json,
            request: Some(request_json),
            rerouted_from: self.machine.rerouted_from(),
        })
    }

    fn from_checkpoint(
        cp: DownloadCheckpoint,
        fallback_protocol: Option<DownloadProtocol>,
        default_seeding_policy: SeedingPolicy,
    ) -> DownloadResult<Self> {
        let envelope: Option<PersistedJobEnvelope> = cp
            .request
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| DownloadError::Serialization(format!("invalid persisted request: {e}")))?;

        let (request, torrent_bytes, seeding_policy, payload_expectation, magnet_conversion_polls) =
            match envelope {
                Some(env) => {
                    let bytes = env
                        .torrent_bytes_b64
                        .map(|s| BASE64.decode(s))
                        .transpose()
                        .map_err(|e| {
                            DownloadError::Serialization(format!(
                                "invalid persisted torrent_bytes: {e}"
                            ))
                        })?;
                    (
                        env.request,
                        bytes,
                        env.seeding_policy,
                        env.payload_expectation,
                        env.magnet_conversion_polls,
                    )
                }
                None => (
                    DownloadRequest {
                        release_guid: cp.item.id.clone(),
                        title: cp.item.name.clone(),
                        magnet_uri: None,
                        torrent_url: None,
                        info_hash: None,
                        save_dir: None,
                        sequential: false,
                    },
                    None,
                    default_seeding_policy,
                    PayloadExpectation::AnyVideo,
                    0,
                ),
            };

        let failure_cause: Option<DownloadFailureCause> = cp
            .failure_cause
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| {
                DownloadError::Serialization(format!("invalid persisted failure_cause: {e}"))
            })?;

        let state = cp
            .orchestrator_state
            .as_deref()
            .and_then(OrchestratorState::parse)
            .unwrap_or_else(|| OrchestratorState::from_domain_state(cp.item.state, cp.imported));

        let machine = DownloadMachine::from_persisted(
            state,
            cp.item.protocol,
            fallback_protocol,
            seeding_policy,
            cp.external_id,
            cp.rerouted_from,
            failure_cause,
            cp.item.output_path,
            cp.item.downloaded_bytes,
            cp.item.total_bytes,
            cp.item.progress_bps,
            cp.imported,
        );

        Ok(Self {
            download_id: cp.item.id,
            request,
            torrent_bytes,
            payload_expectation,
            magnet_conversion_polls,
            machine,
        })
    }
}

pub struct DownloadOrchestrator {
    store: Store,
    real_debrid: Option<Arc<RealDebridClient>>,
    bittorrent: Option<Arc<BitTorrentClient>>,
    qbittorrent: Option<Arc<QBittorrentClient>>,
    fallback_bt_protocol: Option<DownloadProtocol>,
    default_seeding_policy: SeedingPolicy,
    default_output_dir: PathBuf,
    jobs: RwLock<HashMap<String, ManagedJob>>,
    job_locks: RwLock<HashMap<String, Arc<Mutex<()>>>>,
    cancel_lock_wait: watch::Sender<u64>,
}

enum ReconciledBackend {
    Adopted { external_id: String },
    NeedsQBitVerification { external_id: String },
    RemoteError { detail: String },
}

impl DownloadOrchestrator {
    pub fn new(store: Store, default_output_dir: impl Into<PathBuf>) -> Self {
        let (cancel_lock_wait, _) = watch::channel(0);
        Self {
            store,
            real_debrid: None,
            bittorrent: None,
            qbittorrent: None,
            fallback_bt_protocol: None,
            default_seeding_policy: SeedingPolicy::default(),
            default_output_dir: default_output_dir.into(),
            jobs: RwLock::new(HashMap::new()),
            job_locks: RwLock::new(HashMap::new()),
            cancel_lock_wait,
        }
    }

    pub fn subscribe_cancel_lock_wait(&self) -> watch::Receiver<u64> {
        self.cancel_lock_wait.subscribe()
    }

    pub fn with_real_debrid(mut self, client: Arc<RealDebridClient>) -> Self {
        self.real_debrid = Some(client);
        self
    }

    pub fn with_bittorrent(mut self, client: Arc<BitTorrentClient>) -> Self {
        self.bittorrent = Some(client);
        if self.fallback_bt_protocol.is_none() {
            self.fallback_bt_protocol = Some(DownloadProtocol::BitTorrent);
        }
        self
    }

    pub fn with_qbittorrent(mut self, client: Arc<QBittorrentClient>) -> Self {
        self.qbittorrent = Some(client);
        if self.fallback_bt_protocol.is_none() {
            self.fallback_bt_protocol = Some(DownloadProtocol::QBittorrent);
        }
        self
    }

    pub fn with_fallback_protocol(mut self, protocol: Option<DownloadProtocol>) -> Self {
        self.fallback_bt_protocol = protocol.filter(|p| {
            matches!(
                p,
                DownloadProtocol::BitTorrent | DownloadProtocol::QBittorrent
            )
        });
        self
    }

    pub fn with_default_seeding_policy(mut self, policy: SeedingPolicy) -> Self {
        self.default_seeding_policy = policy;
        self
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    async fn job_lock(&self, download_id: &str) -> Arc<Mutex<()>> {
        if let Some(lock) = self.job_locks.read().await.get(download_id) {
            return Arc::clone(lock);
        }
        let mut guard = self.job_locks.write().await;
        Arc::clone(
            guard
                .entry(download_id.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    async fn persist_new_job(
        &self,
        job: &ManagedJob,
        release_link: Option<(&str, &MediaTarget)>,
        event: Option<(&str, serde_json::Value)>,
    ) -> DownloadResult<()> {
        let checkpoint = job.to_checkpoint()?;
        self.store
            .upsert_download_checkpoint_atomic(&checkpoint, release_link, event)
            .await?;
        Ok(())
    }

    async fn persist_job(
        &self,
        job: &ManagedJob,
        event: Option<(&str, serde_json::Value)>,
    ) -> DownloadResult<()> {
        let checkpoint = job.to_checkpoint()?;
        match self
            .store
            .update_existing_download_checkpoint_atomic(&checkpoint, event)
            .await?
        {
            Some(_) => Ok(()),
            None => Err(DownloadError::NotFound(job.download_id.clone())),
        }
    }

    pub async fn forget_download(&self, download_id: &str) {
        self.jobs.write().await.remove(download_id);
    }

    pub async fn get_snapshot(&self, download_id: &str) -> Option<DownloadSnapshot> {
        self.jobs
            .read()
            .await
            .get(download_id)
            .map(ManagedJob::to_snapshot)
    }

    pub async fn list_snapshots(&self) -> Vec<DownloadSnapshot> {
        self.jobs
            .read()
            .await
            .values()
            .map(ManagedJob::to_snapshot)
            .collect()
    }

    pub async fn start_download(
        &self,
        spec: StartDownloadSpec,
    ) -> DownloadResult<DownloadSnapshot> {
        let lock = self.job_lock(&spec.download_id).await;
        let _job_guard = lock.lock().await;

        if let Some(existing) = self.jobs.read().await.get(&spec.download_id) {
            return Ok(existing.to_snapshot());
        }
        if let Some(cp) = self
            .store
            .get_download_checkpoint(&spec.download_id)
            .await?
        {
            let restored = ManagedJob::from_checkpoint(
                cp,
                self.fallback_bt_protocol,
                self.default_seeding_policy,
            )?;
            let snapshot = restored.to_snapshot();
            self.jobs
                .write()
                .await
                .insert(restored.download_id.clone(), restored);
            return Ok(snapshot);
        }

        let policy = spec.seeding_policy.unwrap_or(self.default_seeding_policy);
        let machine = DownloadMachine::new(spec.protocol, self.fallback_bt_protocol, policy);
        let mut job = ManagedJob {
            download_id: spec.download_id.clone(),
            request: spec.request,
            torrent_bytes: spec.torrent_bytes,
            payload_expectation: spec.payload_expectation,
            magnet_conversion_polls: 0,
            machine,
        };

        let link = spec.release_id.as_deref().zip(spec.target.as_ref());
        self.persist_new_job(
            &job,
            link,
            Some((
                "release.grabbed",
                json!({
                    "download_id": job.download_id,
                    "protocol": job.machine.protocol(),
                    "title": job.request.title,
                }),
            )),
        )
        .await?;

        self.submit_active_protocol(&mut job, false).await?;
        let snapshot = job.to_snapshot();
        self.jobs.write().await.insert(job.download_id.clone(), job);
        Ok(snapshot)
    }

    pub async fn resume_from_store(&self) -> DownloadResult<Vec<DownloadSnapshot>> {
        let initial_ids: Vec<String> = self
            .store
            .list_download_checkpoints()
            .await?
            .into_iter()
            .map(|cp| cp.item.id)
            .collect();
        let mut recovered = Vec::new();

        for download_id in initial_ids {
            let lock = self.job_lock(&download_id).await;
            let _job_guard = lock.lock().await;

            let Some(fresh_cp) = self.store.get_download_checkpoint(&download_id).await? else {
                continue;
            };

            let mut job = ManagedJob::from_checkpoint(
                fresh_cp,
                self.fallback_bt_protocol,
                self.default_seeding_policy,
            )?;

            match job.machine.state() {
                OrchestratorState::Queued
                | OrchestratorState::Rerouted
                | OrchestratorState::Submitting => {
                    if job.machine.external_id().is_none() {
                        self.submit_active_protocol(&mut job, true).await?;
                    }
                }
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Seeding => {
                    self.ensure_backend_attached(&mut job).await?;
                }
                OrchestratorState::Completed
                | OrchestratorState::Failed
                | OrchestratorState::Cancelled
                | OrchestratorState::Imported => {}
            }

            let snap = job.to_snapshot();
            self.jobs.write().await.insert(job.download_id.clone(), job);
            recovered.push(snap);
        }

        Ok(recovered)
    }

    async fn reconcile_existing_on_backend(
        &self,
        job: &ManagedJob,
    ) -> DownloadResult<Option<ReconciledBackend>> {
        let expected_hash = job.expected_info_hash();
        match job.machine.protocol() {
            DownloadProtocol::RealDebrid => {
                let rd = self
                    .real_debrid
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::RealDebrid,
                    ))?;
                let existing = rd
                    .list_torrents()
                    .await
                    .map_err(|cause| DownloadError::Extension(cause.into_extension_error()))?;
                if let Some(hash) = expected_hash.as_deref() {
                    return Ok(existing
                        .into_iter()
                        .find(|t| !t.hash.is_empty() && t.hash.eq_ignore_ascii_case(hash))
                        .map(|t| ReconciledBackend::Adopted { external_id: t.id }));
                }
                let mut matches: Vec<String> = existing
                    .into_iter()
                    .filter(|t| !t.filename.is_empty() && t.filename == job.request.title)
                    .map(|t| t.id)
                    .collect();
                if matches.len() == 1 {
                    Ok(matches
                        .pop()
                        .map(|external_id| ReconciledBackend::Adopted { external_id }))
                } else {
                    Ok(None)
                }
            }
            DownloadProtocol::BitTorrent => {
                let bt = self
                    .bittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::BitTorrent,
                    ))?;
                if let Some(hash) = expected_hash.as_deref() {
                    if let Some(handle) = bt.get_handle(hash) {
                        return Ok(Some(ReconciledBackend::Adopted {
                            external_id: handle.info_hash().as_string(),
                        }));
                    }
                    let items = bt.list().await?;
                    return Ok(items
                        .into_iter()
                        .find(|item| item.id.eq_ignore_ascii_case(hash))
                        .map(|item| ReconciledBackend::Adopted {
                            external_id: item.id,
                        }));
                }
                let items = bt.list().await?;
                let mut matches: Vec<String> = items
                    .into_iter()
                    .filter(|item| !item.name.is_empty() && item.name == job.request.title)
                    .map(|item| item.id)
                    .collect();
                if matches.len() == 1 {
                    Ok(matches
                        .pop()
                        .map(|external_id| ReconciledBackend::Adopted { external_id }))
                } else {
                    Ok(None)
                }
            }
            DownloadProtocol::QBittorrent => {
                let qb = self
                    .qbittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::QBittorrent,
                    ))?;
                let found = if let Some(hash) = expected_hash.as_deref() {
                    qb.torrents_info(Some(hash))
                        .await?
                        .into_iter()
                        .find(|t| t.hash.eq_ignore_ascii_case(hash))
                } else {
                    let mut matches: Vec<_> = qb
                        .torrents_info(None)
                        .await?
                        .into_iter()
                        .filter(|t| !t.name.is_empty() && t.name == job.request.title)
                        .collect();
                    if matches.len() == 1 {
                        matches.pop()
                    } else {
                        None
                    }
                };
                Ok(found.map(|info| match classify_qbit_recovery(&info) {
                    QBitRecoveryDisposition::AlreadyActive => ReconciledBackend::Adopted {
                        external_id: info.hash,
                    },
                    QBitRecoveryDisposition::NeedsVerification => {
                        ReconciledBackend::NeedsQBitVerification {
                            external_id: info.hash,
                        }
                    }
                    QBitRecoveryDisposition::RemoteError(detail) => {
                        ReconciledBackend::RemoteError { detail }
                    }
                }))
            }
        }
    }

    async fn ensure_backend_attached(&self, job: &mut ManagedJob) -> DownloadResult<()> {
        match job.machine.protocol() {
            DownloadProtocol::RealDebrid => Ok(()),
            DownloadProtocol::BitTorrent => {
                let bt = self
                    .bittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::BitTorrent,
                    ))?;
                if let Some(ext_id) = job.machine.external_id()
                    && bt.get_handle(ext_id).is_some()
                {
                    return Ok(());
                }
                let item = self.submit_to_bittorrent(bt, job).await?;
                if job.machine.external_id().is_none() {
                    let _ = job.machine.apply(OrchestratorEvent::Submitted {
                        external_id: item.id,
                        waiting_cache: false,
                    });
                    self.persist_job(job, None).await?;
                }
                Ok(())
            }
            DownloadProtocol::QBittorrent => {
                let qb = self
                    .qbittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::QBittorrent,
                    ))?;
                if let Some(ext_id) = job.machine.external_id() {
                    let infos = qb.torrents_info(Some(ext_id)).await?;
                    if !infos.is_empty() {
                        return Ok(());
                    }
                }
                let _ = self.submit_to_qbittorrent(qb, job).await?;
                Ok(())
            }
        }
    }

    async fn submit_active_protocol(
        &self,
        job: &mut ManagedJob,
        reconcile_first: bool,
    ) -> DownloadResult<()> {
        for attempt in 0..2 {
            let should_reconcile = reconcile_first && attempt == 0;
            let rerouted = self.submit_once(job, should_reconcile).await?;
            if !rerouted {
                break;
            }
        }
        Ok(())
    }

    async fn submit_once(
        &self,
        job: &mut ManagedJob,
        reconcile_first: bool,
    ) -> DownloadResult<bool> {
        let was_submitting = job.machine.state() == OrchestratorState::Submitting;
        if matches!(
            job.machine.state(),
            OrchestratorState::Queued | OrchestratorState::Rerouted
        ) {
            let _ = job.machine.apply(OrchestratorEvent::BeginSubmit)?;
            self.persist_job(job, None).await?;
        }

        if (reconcile_first || was_submitting) && job.machine.external_id().is_none() {
            if job.machine.protocol() == DownloadProtocol::QBittorrent
                && let Err(err) = job.validate_qbit_identity()
            {
                return self
                    .record_client_failure(job, qb_error_to_failure_cause(&err))
                    .await;
            }
            if let Some(reconciled) = self.reconcile_existing_on_backend(job).await? {
                let adopted_id =
                    match reconciled {
                        ReconciledBackend::Adopted { external_id } => external_id,
                        ReconciledBackend::NeedsQBitVerification { external_id } => {
                            let qb = self.qbittorrent.as_ref().ok_or(
                                DownloadError::ClientNotConfigured(DownloadProtocol::QBittorrent),
                            )?;
                            match qb
                                .verify_existing_torrent(&external_id, job.payload_expectation)
                                .await
                            {
                                Ok(verified_hash) => verified_hash,
                                Err(err) => {
                                    let cause = qb_error_to_failure_cause(&err);
                                    return self.record_client_failure(job, cause).await;
                                }
                            }
                        }
                        ReconciledBackend::RemoteError { detail } => {
                            return self
                                .record_client_failure(
                                    job,
                                    DownloadFailureCause::ClientError { detail },
                                )
                                .await;
                        }
                    };
                let waiting_cache = job.machine.protocol() == DownloadProtocol::RealDebrid;
                let _ = job.machine.apply(OrchestratorEvent::Submitted {
                    external_id: adopted_id.clone(),
                    waiting_cache,
                })?;
                self.persist_job(
                    job,
                    Some((
                        "download.progressed",
                        json!({
                            "download_id": job.download_id,
                            "state": job.machine.state(),
                            "protocol": job.machine.protocol(),
                            "external_id": adopted_id,
                            "reconciled": true,
                        }),
                    )),
                )
                .await?;
                return Ok(false);
            }
        }

        if job.machine.protocol() == DownloadProtocol::RealDebrid
            && let Some(bytes) = job.torrent_bytes.as_deref()
        {
            let min_bytes = self
                .real_debrid
                .as_ref()
                .map_or(DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, |rd| {
                    rd.config().min_video_bytes_for_large_pack
                });
            if let Err(rej) = inspect_torrent_bytes(bytes, job.payload_expectation, min_bytes) {
                return self
                    .record_client_failure(
                        job,
                        DownloadFailureCause::InvalidPayload {
                            reason: rej.to_string(),
                        },
                    )
                    .await;
            }
        }

        match job.machine.protocol() {
            DownloadProtocol::RealDebrid => {
                let rd = self
                    .real_debrid
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::RealDebrid,
                    ))?;
                let add_res = if let Some(magnet) = &job.request.magnet_uri {
                    rd.add_magnet(magnet).await
                } else if let Some(bytes) = &job.torrent_bytes {
                    rd.add_torrent_bytes(bytes.clone()).await
                } else if let Some(url) = &job.request.torrent_url {
                    match rd.fetch_torrent_url(url).await {
                        Ok(bytes) => {
                            if let Err(rej) = inspect_torrent_bytes(
                                &bytes,
                                job.payload_expectation,
                                rd.config().min_video_bytes_for_large_pack,
                            ) {
                                Err(DownloadFailureCause::InvalidPayload {
                                    reason: rej.to_string(),
                                })
                            } else {
                                job.torrent_bytes = Some(bytes.clone());
                                rd.add_torrent_bytes(bytes).await
                            }
                        }
                        Err(cause) => Err(cause),
                    }
                } else if let Some(hash) = &job.request.info_hash {
                    rd.add_magnet(&magnet_from_infohash(hash)).await
                } else {
                    Err(DownloadFailureCause::ClientError {
                        detail: "download request missing magnet_uri, torrent_bytes, torrent_url, or info_hash".to_owned(),
                    })
                };

                match add_res {
                    Ok(added) => {
                        let _ = job.machine.apply(OrchestratorEvent::Submitted {
                            external_id: added.id.clone(),
                            waiting_cache: true,
                        })?;
                        self.persist_job(
                            job,
                            Some((
                                "download.progressed",
                                json!({
                                    "download_id": job.download_id,
                                    "state": job.machine.state(),
                                    "protocol": job.machine.protocol(),
                                    "external_id": added.id,
                                }),
                            )),
                        )
                        .await?;
                        Ok(false)
                    }
                    Err(cause) => self.record_client_failure(job, cause).await,
                }
            }
            DownloadProtocol::BitTorrent => {
                let bt = self
                    .bittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::BitTorrent,
                    ))?;
                match self.submit_to_bittorrent(bt, job).await {
                    Ok(item) => {
                        let _ = job.machine.apply(OrchestratorEvent::Submitted {
                            external_id: item.id.clone(),
                            waiting_cache: false,
                        })?;
                        self.persist_job(
                            job,
                            Some((
                                "download.progressed",
                                json!({
                                    "download_id": job.download_id,
                                    "state": job.machine.state(),
                                    "protocol": job.machine.protocol(),
                                    "external_id": item.id,
                                }),
                            )),
                        )
                        .await?;
                        Ok(false)
                    }
                    Err(err) => {
                        let cause = qb_error_to_failure_cause(&err);
                        self.record_client_failure(job, cause).await
                    }
                }
            }
            DownloadProtocol::QBittorrent => {
                let qb = self
                    .qbittorrent
                    .as_ref()
                    .ok_or(DownloadError::ClientNotConfigured(
                        DownloadProtocol::QBittorrent,
                    ))?;
                match self.submit_to_qbittorrent(qb, job).await {
                    Ok(ext_id) => {
                        let _ = job.machine.apply(OrchestratorEvent::Submitted {
                            external_id: ext_id.clone(),
                            waiting_cache: false,
                        })?;
                        self.persist_job(
                            job,
                            Some((
                                "download.progressed",
                                json!({
                                    "download_id": job.download_id,
                                    "state": job.machine.state(),
                                    "protocol": job.machine.protocol(),
                                    "external_id": ext_id,
                                }),
                            )),
                        )
                        .await?;
                        Ok(false)
                    }
                    Err(err) => {
                        let cause = qb_error_to_failure_cause(&err);
                        self.record_client_failure(job, cause).await
                    }
                }
            }
        }
    }

    async fn submit_to_bittorrent(
        &self,
        bt: &BitTorrentClient,
        job: &ManagedJob,
    ) -> DownloadResult<DownloadItem> {
        bt.submit_request_verified(
            &job.request,
            job.torrent_bytes.clone().map(Bytes::from),
            job.payload_expectation,
        )
        .await
    }

    async fn submit_to_qbittorrent(
        &self,
        qb: &QBittorrentClient,
        job: &ManagedJob,
    ) -> DownloadResult<String> {
        let item = qb
            .submit_request_verified(
                &job.request,
                job.torrent_bytes.clone(),
                job.machine.seeding_policy(),
                job.payload_expectation,
            )
            .await?;
        Ok(item.id)
    }

    async fn record_client_failure(
        &self,
        job: &mut ManagedJob,
        cause: DownloadFailureCause,
    ) -> DownloadResult<bool> {
        let effects = job.machine.apply(OrchestratorEvent::ClientFailure {
            cause: cause.clone(),
        })?;

        for effect in &effects {
            if let MachineEffect::CleanupRemote {
                protocol: DownloadProtocol::RealDebrid,
                external_id,
            } = effect
                && let Some(rd) = &self.real_debrid
            {
                let _ = rd.delete_torrent(external_id).await;
            }
        }

        let is_rerouted = job.machine.state() == OrchestratorState::Rerouted;
        self.persist_job(
            job,
            Some((
                "download.failed",
                json!({
                    "download_id": job.download_id,
                    "rerouted": is_rerouted,
                    "protocol": job.machine.protocol(),
                    "rerouted_from": job.machine.rerouted_from(),
                    "cause": cause,
                }),
            )),
        )
        .await?;

        Ok(is_rerouted)
    }

    async fn handle_client_failure(
        &self,
        job: &mut ManagedJob,
        cause: DownloadFailureCause,
    ) -> DownloadResult<()> {
        if self.record_client_failure(job, cause).await? {
            self.submit_active_protocol(job, false).await?;
        }
        Ok(())
    }

    pub async fn poll_download(&self, download_id: &str) -> DownloadResult<DownloadSnapshot> {
        let lock = self.job_lock(download_id).await;
        let _job_guard = lock.lock().await;

        let mut job = self
            .jobs
            .read()
            .await
            .get(download_id)
            .cloned()
            .ok_or_else(|| DownloadError::NotFound(download_id.to_owned()))?;

        if job.machine.state().is_terminal() || job.machine.state() == OrchestratorState::Completed
        {
            return Ok(job.to_snapshot());
        }

        if matches!(
            job.machine.state(),
            OrchestratorState::Queued | OrchestratorState::Rerouted | OrchestratorState::Submitting
        ) && job.machine.external_id().is_none()
        {
            self.submit_active_protocol(&mut job, true).await?;
            let snap = job.to_snapshot();
            self.jobs.write().await.insert(job.download_id.clone(), job);
            return Ok(snap);
        }

        let poll_res = match job.machine.protocol() {
            DownloadProtocol::RealDebrid => self.poll_real_debrid(&mut job).await,
            DownloadProtocol::BitTorrent => self.poll_bittorrent(&mut job).await,
            DownloadProtocol::QBittorrent => self.poll_qbittorrent(&mut job).await,
        };
        if let Err(DownloadError::NotFound(id)) = poll_res {
            self.jobs.write().await.remove(download_id);
            return Err(DownloadError::NotFound(id));
        }
        poll_res?;

        let snap = job.to_snapshot();
        let mut jobs = self.jobs.write().await;
        if jobs.contains_key(&job.download_id) {
            jobs.insert(job.download_id.clone(), job);
        }
        Ok(snap)
    }

    async fn poll_real_debrid(&self, job: &mut ManagedJob) -> DownloadResult<()> {
        let rd = self
            .real_debrid
            .as_ref()
            .ok_or(DownloadError::ClientNotConfigured(
                DownloadProtocol::RealDebrid,
            ))?;
        let ext_id = job
            .machine
            .external_id()
            .ok_or_else(|| DownloadError::InvalidConfig("missing RD external_id".to_owned()))?
            .to_owned();

        let info = match rd.torrent_info(&ext_id).await {
            Ok(info) => info,
            Err(cause) => {
                self.handle_client_failure(job, cause).await?;
                return Ok(());
            }
        };

        match classify_rd_info(&info) {
            RdTorrentPhase::MagnetConversion => {
                job.magnet_conversion_polls = job.magnet_conversion_polls.saturating_add(1);
                if job.magnet_conversion_polls >= rd.max_magnet_conversion_polls() {
                    let cause = DownloadFailureCause::MagnetConversionStalled {
                        detail: format!(
                            "real-debrid remained in magnet_conversion after {} polls",
                            job.magnet_conversion_polls
                        ),
                    };
                    self.handle_client_failure(job, cause).await?;
                } else {
                    let _ = job.machine.apply(OrchestratorEvent::CachePending {
                        progress_bps: Some(0),
                    })?;
                    self.persist_job(job, None).await?;
                }
            }
            RdTorrentPhase::WaitingFilesSelection => {
                let selected_ids = match inspect_rd_files(
                    &info.files,
                    job.payload_expectation,
                    rd.config().min_video_bytes_for_large_pack,
                ) {
                    Ok(ids) => ids,
                    Err(rej) => {
                        self.handle_client_failure(
                            job,
                            DownloadFailureCause::InvalidPayload {
                                reason: rej.to_string(),
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                };
                if let Err(cause) = rd.select_files(&ext_id, &selected_ids).await {
                    self.handle_client_failure(job, cause).await?;
                    return Ok(());
                }
                let _ = job.machine.apply(OrchestratorEvent::CachePending {
                    progress_bps: Some(0),
                })?;
                self.persist_job(job, None).await?;
            }
            RdTorrentPhase::Caching { progress_bps: bps } => {
                let _ = job.machine.apply(OrchestratorEvent::CachePending {
                    progress_bps: Some(bps),
                })?;
                self.persist_job(job, None).await?;
            }
            RdTorrentPhase::ReadyToDownload { links } => {
                if links.is_empty() {
                    self.handle_client_failure(
                        job,
                        DownloadFailureCause::ClientError {
                            detail: "real-debrid torrent downloaded with no links".to_owned(),
                        },
                    )
                    .await?;
                    return Ok(());
                }

                let mut unrestricted_links = Vec::with_capacity(links.len());
                let mut total_expected_bytes = 0u64;
                for raw_link in &links {
                    match rd.unrestrict_link(raw_link).await {
                        Ok(link) => {
                            total_expected_bytes =
                                total_expected_bytes.saturating_add(link.filesize);
                            unrestricted_links.push(link);
                        }
                        Err(cause) => {
                            self.handle_client_failure(job, cause).await?;
                            return Ok(());
                        }
                    }
                }

                let _ = job.machine.apply(OrchestratorEvent::DownloadStarted {
                    total_bytes: total_expected_bytes.max(info.bytes),
                })?;
                self.persist_job(
                    job,
                    Some((
                        "download.progressed",
                        json!({
                            "download_id": job.download_id,
                            "state": job.machine.state(),
                            "file_count": unrestricted_links.len(),
                        }),
                    )),
                )
                .await?;

                let dest_dir = job
                    .request
                    .save_dir
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.default_output_dir.clone());

                let mut used_filenames = HashSet::new();
                let mut downloaded_files = Vec::with_capacity(unrestricted_links.len());
                let mut total_written = 0u64;
                for unrestricted in &unrestricted_links {
                    let unique_name =
                        disambiguate_filename(&mut used_filenames, &unrestricted.filename);
                    match rd
                        .download_unrestricted_file_as(
                            unrestricted,
                            &dest_dir,
                            &unique_name,
                            |_, _| {},
                        )
                        .await
                    {
                        Ok((path, written)) => {
                            total_written = total_written.saturating_add(written);
                            downloaded_files.push(path.to_string_lossy().into_owned());
                        }
                        Err(cause) => {
                            self.handle_client_failure(job, cause).await?;
                            return Ok(());
                        }
                    }
                }

                let output_path = if downloaded_files.len() == 1 {
                    downloaded_files[0].clone()
                } else {
                    dest_dir.to_string_lossy().into_owned()
                };

                let _ = job.machine.apply(OrchestratorEvent::TransferCompleted {
                    output_path: output_path.clone(),
                    total_bytes: total_written.max(total_expected_bytes),
                })?;
                self.persist_job(
                    job,
                    Some((
                        "download.completed",
                        json!({
                            "download_id": job.download_id,
                            "protocol": job.machine.protocol(),
                            "output_path": output_path,
                            "downloaded_files": downloaded_files,
                        }),
                    )),
                )
                .await?;
            }
            RdTorrentPhase::Failed(cause) => {
                self.handle_client_failure(job, cause).await?;
            }
        }

        Ok(())
    }

    async fn poll_bittorrent(&self, job: &mut ManagedJob) -> DownloadResult<()> {
        let bt = self
            .bittorrent
            .as_ref()
            .ok_or(DownloadError::ClientNotConfigured(
                DownloadProtocol::BitTorrent,
            ))?;
        let ext_id = job
            .machine
            .external_id()
            .ok_or_else(|| DownloadError::InvalidConfig("missing BT external_id".to_owned()))?
            .to_owned();

        let snap = match bt.inspect_torrent(&ext_id).await {
            Ok(s) => s,
            Err(err) => {
                self.handle_client_failure(job, DownloadFailureCause::from_extension_error(&err))
                    .await?;
                return Ok(());
            }
        };

        if let Some(err_msg) = snap.item.error {
            self.handle_client_failure(job, DownloadFailureCause::ClientError { detail: err_msg })
                .await?;
            return Ok(());
        }

        if job.machine.state() == OrchestratorState::Seeding {
            let mut candidate = job.machine.clone();
            let effects = candidate.apply(OrchestratorEvent::SeedingProgress {
                uploaded_bytes: snap.uploaded_bytes,
                total_bytes: snap.total_bytes,
                seed_elapsed_secs: snap.seeding_elapsed_secs,
            })?;
            self.execute_bt_effects(&effects).await?;
            job.machine = candidate;

            let event = (job.machine.state() == OrchestratorState::Completed
                || job.machine.state() == OrchestratorState::Imported)
                .then(|| {
                    (
                        "download.completed",
                        json!({
                            "download_id": job.download_id,
                            "protocol": job.machine.protocol(),
                            "output_path": job.machine.output_path(),
                        }),
                    )
                });
            self.persist_job(job, event).await?;
            return Ok(());
        }

        if snap.finished {
            let output_path = snap
                .item
                .output_path
                .unwrap_or_else(|| snap.output_folder.to_string_lossy().into_owned());
            let mut candidate = job.machine.clone();
            let effects = candidate.apply(OrchestratorEvent::TransferCompleted {
                output_path: output_path.clone(),
                total_bytes: snap.total_bytes,
            })?;
            self.execute_bt_effects(&effects).await?;
            job.machine = candidate;

            self.persist_job(
                job,
                Some((
                    "download.completed",
                    json!({
                        "download_id": job.download_id,
                        "protocol": job.machine.protocol(),
                        "state": job.machine.state(),
                        "output_path": output_path,
                    }),
                )),
            )
            .await?;
        } else {
            let _ = job.machine.apply(OrchestratorEvent::Progress {
                downloaded_bytes: snap.item.downloaded_bytes,
                total_bytes: snap.total_bytes,
            })?;
            self.persist_job(job, None).await?;
        }

        Ok(())
    }

    async fn poll_qbittorrent(&self, job: &mut ManagedJob) -> DownloadResult<()> {
        let qb = self
            .qbittorrent
            .as_ref()
            .ok_or(DownloadError::ClientNotConfigured(
                DownloadProtocol::QBittorrent,
            ))?;
        let ext_id = job
            .machine
            .external_id()
            .ok_or_else(|| DownloadError::InvalidConfig("missing qBit external_id".to_owned()))?
            .to_owned();

        let infos = match qb.torrents_info(Some(&ext_id)).await {
            Ok(i) => i,
            Err(err) => {
                self.handle_client_failure(job, DownloadFailureCause::from_extension_error(&err))
                    .await?;
                return Ok(());
            }
        };

        let Some(info) = infos.into_iter().next() else {
            return Ok(());
        };

        let item = QBittorrentClient::info_to_download_item(&info);
        if let Some(err_msg) = item.error {
            self.handle_client_failure(job, DownloadFailureCause::ClientError { detail: err_msg })
                .await?;
            return Ok(());
        }

        if job.machine.state() == OrchestratorState::Seeding {
            let mut candidate = job.machine.clone();
            let effects = candidate.apply(OrchestratorEvent::SeedingProgress {
                uploaded_bytes: info.uploaded,
                total_bytes: item.total_bytes,
                seed_elapsed_secs: info.seeding_time,
            })?;
            self.execute_bt_effects(&effects).await?;
            job.machine = candidate;
            self.persist_job(job, None).await?;
            return Ok(());
        }

        if is_qbit_completed(&info) {
            let output_path = item.output_path.unwrap_or_default();
            let mut candidate = job.machine.clone();
            let effects = candidate.apply(OrchestratorEvent::TransferCompleted {
                output_path: output_path.clone(),
                total_bytes: item.total_bytes,
            })?;
            self.execute_bt_effects(&effects).await?;
            job.machine = candidate;

            self.persist_job(
                job,
                Some((
                    "download.completed",
                    json!({
                        "download_id": job.download_id,
                        "protocol": job.machine.protocol(),
                        "state": job.machine.state(),
                        "output_path": output_path,
                    }),
                )),
            )
            .await?;
        } else {
            let _ = job.machine.apply(OrchestratorEvent::Progress {
                downloaded_bytes: item.downloaded_bytes,
                total_bytes: item.total_bytes,
            })?;
            self.persist_job(job, None).await?;
        }

        Ok(())
    }

    async fn execute_bt_effects(&self, effects: &[MachineEffect]) -> DownloadResult<()> {
        for effect in effects {
            match effect {
                MachineEffect::RemoveTorrentKeepFiles {
                    protocol: DownloadProtocol::BitTorrent,
                    external_id,
                } => {
                    let bt = self
                        .bittorrent
                        .as_ref()
                        .ok_or(DownloadError::ClientNotConfigured(
                            DownloadProtocol::BitTorrent,
                        ))?;
                    match bt.remove_torrent(external_id, false).await {
                        Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                        Err(err) => return Err(DownloadError::Extension(err)),
                    }
                }
                MachineEffect::RemoveTorrentKeepFiles {
                    protocol: DownloadProtocol::QBittorrent,
                    external_id,
                } => {
                    let qb =
                        self.qbittorrent
                            .as_ref()
                            .ok_or(DownloadError::ClientNotConfigured(
                                DownloadProtocol::QBittorrent,
                            ))?;
                    match qb.stop_torrent(external_id).await {
                        Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                        Err(err) => return Err(DownloadError::Extension(err)),
                    }
                    match qb.delete_torrent(external_id, false).await {
                        Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                        Err(err) => return Err(DownloadError::Extension(err)),
                    }
                }
                MachineEffect::CancelOnClient {
                    protocol,
                    external_id,
                    delete_files,
                } => {
                    match protocol {
                        DownloadProtocol::RealDebrid => {
                            let rd = self.real_debrid.as_ref().ok_or(
                                DownloadError::ClientNotConfigured(DownloadProtocol::RealDebrid),
                            )?;
                            if let Err(cause) = rd.delete_torrent(external_id).await {
                                let ext = cause.into_extension_error();
                                if !matches!(ext, ExtensionError::NotFound { .. }) {
                                    return Err(DownloadError::Extension(ext));
                                }
                            }
                        }
                        DownloadProtocol::BitTorrent => {
                            let bt = self.bittorrent.as_ref().ok_or(
                                DownloadError::ClientNotConfigured(DownloadProtocol::BitTorrent),
                            )?;
                            match bt.remove_torrent(external_id, *delete_files).await {
                                Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                                Err(err) => return Err(DownloadError::Extension(err)),
                            }
                        }
                        DownloadProtocol::QBittorrent => {
                            let qb = self.qbittorrent.as_ref().ok_or(
                                DownloadError::ClientNotConfigured(DownloadProtocol::QBittorrent),
                            )?;
                            match qb.stop_torrent(external_id).await {
                                Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                                Err(err) => return Err(DownloadError::Extension(err)),
                            }
                            match qb.delete_torrent(external_id, *delete_files).await {
                                Ok(()) | Err(ExtensionError::NotFound { .. }) => {}
                                Err(err) => return Err(DownloadError::Extension(err)),
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub async fn mark_imported(&self, download_id: &str) -> DownloadResult<DownloadSnapshot> {
        let lock = self.job_lock(download_id).await;
        let _job_guard = lock.lock().await;

        let mut job = self
            .jobs
            .read()
            .await
            .get(download_id)
            .cloned()
            .ok_or_else(|| DownloadError::NotFound(download_id.to_owned()))?;

        let mut candidate = job.machine.clone();
        let effects = candidate.apply(OrchestratorEvent::MarkImported)?;
        self.execute_bt_effects(&effects).await?;
        job.machine = candidate;

        self.persist_job(&job, None).await?;
        let snap = job.to_snapshot();
        let mut jobs = self.jobs.write().await;
        if jobs.contains_key(&job.download_id) {
            jobs.insert(job.download_id.clone(), job);
        }
        Ok(snap)
    }

    pub async fn cancel_download(
        &self,
        download_id: &str,
        delete_files: bool,
        reason: Option<String>,
    ) -> DownloadResult<DownloadSnapshot> {
        self.cancel_download_inner(download_id, delete_files, reason, false)
            .await
    }

    pub async fn cancel_active_download(
        &self,
        download_id: &str,
        delete_files: bool,
        reason: Option<String>,
    ) -> DownloadResult<DownloadSnapshot> {
        self.cancel_download_inner(download_id, delete_files, reason, true)
            .await
    }

    async fn cancel_download_inner(
        &self,
        download_id: &str,
        delete_files: bool,
        reason: Option<String>,
        forbid_completed: bool,
    ) -> DownloadResult<DownloadSnapshot> {
        let lock = self.job_lock(download_id).await;
        self.cancel_lock_wait.send_modify(|n| *n += 1);
        let _job_guard = lock.lock().await;

        let mut job = self
            .jobs
            .read()
            .await
            .get(download_id)
            .cloned()
            .ok_or_else(|| DownloadError::NotFound(download_id.to_owned()))?;

        if forbid_completed
            && matches!(
                job.machine.state(),
                OrchestratorState::Completed
                    | OrchestratorState::Seeding
                    | OrchestratorState::Imported
                    | OrchestratorState::Failed
                    | OrchestratorState::Cancelled
            )
        {
            return Err(DownloadError::InvalidTransition {
                from: job.machine.state(),
                event: "cancel_active",
            });
        }

        let mut candidate = job.machine.clone();
        let effects = candidate.apply(OrchestratorEvent::Cancel {
            delete_files,
            reason,
        })?;
        self.execute_bt_effects(&effects).await?;
        job.machine = candidate;

        self.persist_job(
            &job,
            Some((
                "download.failed",
                json!({
                    "download_id": job.download_id,
                    "protocol": job.machine.protocol(),
                    "cancelled": true,
                    "delete_files": delete_files,
                }),
            )),
        )
        .await?;
        let snap = job.to_snapshot();
        let mut jobs = self.jobs.write().await;
        if jobs.contains_key(&job.download_id) {
            jobs.insert(job.download_id.clone(), job);
        }
        Ok(snap)
    }
}

fn qb_error_to_failure_cause(err: &DownloadError) -> DownloadFailureCause {
    match err {
        DownloadError::InvalidPayload(rej) => DownloadFailureCause::InvalidPayload {
            reason: rej.to_string(),
        },
        DownloadError::InvalidPayloadCleanupFailed {
            rejection,
            hash,
            cleanup_error,
        } => DownloadFailureCause::InvalidPayload {
            reason: format!("{rejection} (remote cleanup failed for {hash}: {cleanup_error})"),
        },
        DownloadError::Extension(ext) => DownloadFailureCause::from_extension_error(ext),
        other => DownloadFailureCause::ClientError {
            detail: other.to_string(),
        },
    }
}
