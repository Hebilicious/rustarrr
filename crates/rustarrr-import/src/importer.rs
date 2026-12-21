use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, Weak};

use chrono::Utc;
use crc_turbo::{CrcAlgorithm, Digest};
use rustarrr_domain::{MediaFile, MediaServer};
use rustarrr_store::{EventRecord, ImportJournalState, MediaTarget, Store};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::{ImportError, ImportResult};
use crate::machine::{ImportEffect, ImportEvent, ImportMachine, ImportMode, RecoveryObservation};
use crate::naming::{
    MediaNaming, ensure_contained_in_any_root, ensure_contained_within, find_containing_root,
    jellyfin_destination_path, prune_empty_ancestors,
};
use crate::probe::{ProbeConfig, ProbeOutput, probe_file_async};

const IO_BUF_SIZE: usize = 64 * 1024;

const IMPORTABLE_VIDEO_EXTENSIONS: &[&str] = &[
    "mkv", "mp4", "m4v", "avi", "ts", "m2ts", "mov", "wmv", "webm", "flv", "mpg", "mpeg",
];

const SAMPLE_PATH_MARKERS: &[&str] = &[
    "sample",
    "samples",
    "trailer",
    "trailers",
    "featurette",
    "featurettes",
    "preview",
    "previews",
];

const PROMO_CLIP_STEMS: &[&str] = &["rarbg", "rarbg.com", "rarbg.to", "rarbg_do_not_mirror"];

fn is_importable_video_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower_ext = ext.to_ascii_lowercase();
    if !IMPORTABLE_VIDEO_EXTENSIONS
        .iter()
        .any(|candidate| *candidate == lower_ext)
    {
        return false;
    }
    let normalized = path.to_string_lossy().to_ascii_lowercase();
    let components: Vec<&str> = normalized
        .split(['/', '\\'])
        .filter(|c| !c.is_empty())
        .collect();
    let Some((filename, dirs)) = components.split_last() else {
        return false;
    };
    for dir in dirs {
        if dir
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| SAMPLE_PATH_MARKERS.contains(&token))
        {
            return false;
        }
    }
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    if PROMO_CLIP_STEMS.contains(&stem) {
        return false;
    }
    !stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| SAMPLE_PATH_MARKERS.contains(&token))
}

pub fn discover_importable_media_files(dir: &Path) -> ImportResult<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            // librqbit's FilesystemStorage::init pre-creates 0-byte placeholder files for unselected only_files entries.
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            if is_importable_video_path(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

#[derive(Debug, Clone, Default)]
pub struct ImportRoots {
    pub library_roots: Vec<PathBuf>,
    pub download_roots: Vec<PathBuf>,
}

impl ImportRoots {
    pub fn new(library_roots: Vec<PathBuf>, download_roots: Vec<PathBuf>) -> Self {
        Self {
            library_roots,
            download_roots,
        }
    }

    pub fn all_roots(&self) -> Vec<PathBuf> {
        self.library_roots
            .iter()
            .chain(self.download_roots.iter())
            .cloned()
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct ImportRequest {
    pub job_id: String,
    pub target: MediaTarget,
    pub download_id: Option<String>,
    pub media_file_id: String,
    pub source_path: PathBuf,
    pub library_root: PathBuf,
    pub naming: MediaNaming,
    pub mode: ImportMode,
    pub replace_existing: bool,
    pub required_subtitle_languages: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ImportOutcome {
    pub job_id: String,
    pub media_file: MediaFile,
    pub probe: ProbeOutput,
    pub event: EventRecord,
    pub crc32: u32,
    pub mode: ImportMode,
    pub jellyfin_sync_warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    RolledBack,
    ResumedCommit,
    FinalizedCleanup,
    MarkedFailed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryResult {
    pub job_id: String,
    pub media_file_id: String,
    pub final_state: ImportJournalState,
    pub action: RecoveryAction,
    pub jellyfin_sync_warning: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    MidStageWrite,
    CorruptStagedFile,
    BeforePublishRename,
    AfterRenameBeforeDbCommit,
    AfterDbCommitBeforeSourceCleanup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultAction {
    Continue,
    Crash,
    CorruptStageByte,
}

pub trait FaultHook: Send + Sync {
    fn check(&self, point: FaultPoint) -> FaultAction;
}

#[derive(Debug, Default)]
pub struct NoopFaultHook;

impl FaultHook for NoopFaultHook {
    fn check(&self, _point: FaultPoint) -> FaultAction {
        FaultAction::Continue
    }
}

pub fn crc32_file(path: &Path) -> ImportResult<(u64, u32)> {
    let mut file = File::open(path)?;
    let mut digest = Digest::new(CrcAlgorithm::Crc32IsoHdlc);
    let mut buf = vec![0u8; IO_BUF_SIZE];
    let mut total = 0u64;
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        digest.update(&buf[..read]);
        total = total.saturating_add(read as u64);
    }
    Ok((total, digest.finalize() as u32))
}

async fn crc32_file_async(path: PathBuf) -> ImportResult<(u64, u32)> {
    tokio::task::spawn_blocking(move || crc32_file(&path))
        .await
        .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())))?
}

fn sanitize_job_id(job_id: &str) -> ImportResult<String> {
    let trimmed = job_id.trim();
    if trimmed.is_empty()
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ImportError::InvalidInput(format!(
            "invalid import job_id `{job_id}`"
        )));
    }
    Ok(trimmed.to_owned())
}

pub fn stage_path_for(dest_path: &Path, job_id: &str) -> ImportResult<PathBuf> {
    let safe_id = sanitize_job_id(job_id)?;
    let parent = dest_path.parent().ok_or_else(|| {
        ImportError::InvalidInput("destination path has no parent directory".to_owned())
    })?;
    Ok(parent.join(format!(".rustarrr-stage.{safe_id}.part")))
}

fn sync_dir(dir: &Path) -> ImportResult<()> {
    let handle = File::open(dir)?;
    handle.sync_all()?;
    Ok(())
}

fn is_cross_device(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

#[cfg(unix)]
pub(crate) fn files_share_inode(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
pub(crate) fn files_share_inode(_a: &Path, _b: &Path) -> bool {
    false
}

enum AcquiredStage {
    CopyWriter(File),
    Hardlinked,
}

fn acquire_stage_blocking(
    source: &Path,
    stage: &Path,
    mode: ImportMode,
) -> ImportResult<AcquiredStage> {
    if let Some(parent) = stage.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match mode {
        ImportMode::MoveAndRemove => {
            let writer = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(stage)?;
            Ok(AcquiredStage::CopyWriter(writer))
        }
        ImportMode::Hardlink {
            allow_copy_fallback,
        } => match std::fs::hard_link(source, stage) {
            Ok(()) => Ok(AcquiredStage::Hardlinked),
            Err(err) if is_cross_device(&err) => {
                if allow_copy_fallback {
                    let writer = OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(stage)?;
                    Ok(AcquiredStage::CopyWriter(writer))
                } else {
                    Err(ImportError::CrossDeviceHardlink {
                        source_path: source.to_path_buf(),
                        stage_path: stage.to_path_buf(),
                    })
                }
            }
            Err(err) => Err(err.into()),
        },
    }
}

fn populate_stage_blocking(
    source: &Path,
    stage: &Path,
    acquired: AcquiredStage,
    crash_mid_write: bool,
) -> ImportResult<()> {
    match acquired {
        AcquiredStage::Hardlinked => {
            if crash_mid_write {
                return Err(ImportError::FaultInjected {
                    stage: "mid_stage_write",
                });
            }
            if let Some(parent) = stage.parent() {
                sync_dir(parent)?;
            }
            Ok(())
        }
        AcquiredStage::CopyWriter(mut writer) => {
            let mut reader = File::open(source)?;
            let mut buf = vec![0u8; IO_BUF_SIZE];
            let mut wrote_any = false;
            loop {
                let read = reader.read(&mut buf)?;
                if read == 0 {
                    break;
                }
                if crash_mid_write {
                    let partial = (read / 2).max(1);
                    writer.write_all(&buf[..partial])?;
                    writer.flush()?;
                    return Err(ImportError::FaultInjected {
                        stage: "mid_stage_write",
                    });
                }
                writer.write_all(&buf[..read])?;
                wrote_any = true;
            }
            if !wrote_any && crash_mid_write {
                return Err(ImportError::FaultInjected {
                    stage: "mid_stage_write",
                });
            }
            writer.flush()?;
            writer.sync_all()?;
            Ok(())
        }
    }
}

fn corrupt_first_byte_blocking(stage: &Path) -> ImportResult<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(stage)?;
    let mut byte = [0u8; 1];
    let n = file.read(&mut byte)?;
    if n == 1 {
        byte[0] ^= 0xff;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&byte)?;
    } else {
        file.write_all(&[0xaa])?;
    }
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

enum PublishFailure {
    NotPublished(ImportError),
    AfterPublish(ImportError),
}

fn publish_staged_file(
    stage: &Path,
    dest: &Path,
    replace_existing: bool,
) -> Result<(), PublishFailure> {
    let parent = dest.parent().ok_or_else(|| {
        PublishFailure::NotPublished(ImportError::InvalidInput(
            "destination path has no parent directory".to_owned(),
        ))
    })?;
    if replace_existing {
        std::fs::rename(stage, dest).map_err(|err| PublishFailure::NotPublished(err.into()))?;
        sync_dir(parent).map_err(PublishFailure::AfterPublish)?;
        return Ok(());
    }
    match std::fs::hard_link(stage, dest) {
        Ok(()) => {
            sync_dir(parent).map_err(PublishFailure::AfterPublish)?;
            remove_file_if_exists(stage).map_err(PublishFailure::AfterPublish)?;
            sync_dir(parent).map_err(PublishFailure::AfterPublish)?;
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(
            PublishFailure::NotPublished(ImportError::DestinationExists {
                path: dest.to_path_buf(),
            }),
        ),
        Err(err) if err.kind() == std::io::ErrorKind::Unsupported => Err(
            PublishFailure::NotPublished(ImportError::NoClobberUnsupported {
                path: dest.to_path_buf(),
            }),
        ),
        Err(err) => Err(PublishFailure::NotPublished(err.into())),
    }
}

fn remove_file_if_exists(path: &Path) -> ImportResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

type DestLockTable = Arc<StdMutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>>;

struct DestinationLockGuard {
    guard: Option<OwnedMutexGuard<()>>,
    key: PathBuf,
    table: DestLockTable,
}

impl Drop for DestinationLockGuard {
    fn drop(&mut self) {
        drop(self.guard.take());
        if let Ok(mut map) = self.table.lock()
            && let Some(weak) = map.get(&self.key)
            && weak.strong_count() == 0
        {
            map.remove(&self.key);
        }
    }
}

pub struct ImportRunner {
    store: Store,
    roots: ImportRoots,
    probe_config: ProbeConfig,
    media_server: Option<Arc<dyn MediaServer>>,
    fault_hook: Arc<dyn FaultHook>,
    dest_locks: DestLockTable,
}

impl ImportRunner {
    pub fn new(store: Store, roots: ImportRoots) -> Self {
        Self {
            store,
            roots,
            probe_config: ProbeConfig::default(),
            media_server: None,
            fault_hook: Arc::new(NoopFaultHook),
            dest_locks: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn with_media_server(mut self, media_server: Arc<dyn MediaServer>) -> Self {
        self.media_server = Some(media_server);
        self
    }

    pub fn with_fault_hook(mut self, fault_hook: Arc<dyn FaultHook>) -> Self {
        self.fault_hook = fault_hook;
        self
    }

    async fn lock_destination(&self, dest: &Path) -> DestinationLockGuard {
        let key = dest.to_path_buf();
        let mutex = {
            let mut map = self
                .dest_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            map.retain(|_, weak| weak.strong_count() > 0);
            if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
                existing
            } else {
                let fresh = Arc::new(AsyncMutex::new(()));
                map.insert(key.clone(), Arc::downgrade(&fresh));
                fresh
            }
        };
        let guard = mutex.lock_owned().await;
        DestinationLockGuard {
            guard: Some(guard),
            key,
            table: Arc::clone(&self.dest_locks),
        }
    }

    async fn sync_media_server(&self, media_file: &mut MediaFile) -> Option<String> {
        let server = self.media_server.as_ref()?;
        if let Err(err) = server.rescan_path(&media_file.path).await {
            return Some(format!("media server rescan failed: {err}"));
        }
        match server.lookup_by_path(&media_file.path).await {
            Ok(Some(item_id)) => {
                match self
                    .store
                    .update_media_file_jellyfin_id(&media_file.id, Some(&item_id))
                    .await
                {
                    Ok(updated) => {
                        *media_file = updated;
                        None
                    }
                    Err(err) => Some(format!("failed persisting jellyfin item id: {err}")),
                }
            }
            Ok(None) => Some(format!(
                "media server did not index `{}` after rescan",
                media_file.path
            )),
            Err(err) => Some(format!("media server lookup failed: {err}")),
        }
    }

    async fn fail_step_and_cleanup(
        &self,
        machine: &mut ImportMachine,
        stage_path: &Path,
        reason: String,
        stage_owned: bool,
    ) {
        if machine
            .transition(
                ImportEvent::StepFailed {
                    reason,
                    stage_owned,
                },
                Utc::now(),
            )
            .is_err()
        {
            return;
        }
        if self
            .store
            .upsert_import_journal(&machine.to_journal())
            .await
            .is_err()
        {
            return;
        }
        if stage_owned
            && self.cleanup_stage_and_empty_dirs(stage_path).is_ok()
            && machine
                .transition(ImportEvent::CleanupComplete, Utc::now())
                .is_ok()
        {
            let _ = self
                .store
                .upsert_import_journal(&machine.to_journal())
                .await;
        }
    }

    fn validate_library_root(&self, root: &Path) -> ImportResult<PathBuf> {
        let canonical = std::fs::canonicalize(root).map_err(|_| ImportError::PathContainment {
            path: root.to_path_buf(),
        })?;
        for configured in &self.roots.library_roots {
            if let Ok(conf_canon) = std::fs::canonicalize(configured)
                && canonical == conf_canon
            {
                return Ok(canonical);
            }
        }
        Err(ImportError::PathContainment {
            path: root.to_path_buf(),
        })
    }

    fn cleanup_stage_and_empty_dirs(&self, stage_path: &Path) -> ImportResult<()> {
        if let Ok(meta) = std::fs::symlink_metadata(stage_path)
            && meta.file_type().is_symlink()
        {
            return Err(ImportError::PathContainment {
                path: stage_path.to_path_buf(),
            });
        }
        let (root, resolved) = find_containing_root(&self.roots.library_roots, stage_path)
            .ok_or_else(|| ImportError::PathContainment {
                path: stage_path.to_path_buf(),
            })?;
        remove_file_if_exists(&resolved)?;
        if let Some(parent) = resolved.parent() {
            let _ = prune_empty_ancestors(&root, parent);
        }
        Ok(())
    }

    fn cleanup_source_if_move(&self, source_path: &Path) -> ImportResult<()> {
        let (root, resolved) = find_containing_root(&self.roots.download_roots, source_path)
            .ok_or_else(|| ImportError::PathContainment {
                path: source_path.to_path_buf(),
            })?;
        remove_file_if_exists(&resolved)?;
        if let Some(parent) = resolved.parent() {
            let _ = prune_empty_ancestors(&root, parent);
        }
        Ok(())
    }

    pub async fn import_file(&self, request: ImportRequest) -> ImportResult<ImportOutcome> {
        let canonical_library_root = self.validate_library_root(&request.library_root)?;
        let canonical_source =
            ensure_contained_in_any_root(&self.roots.download_roots, &request.source_path)?;

        let source_meta = std::fs::metadata(&canonical_source)?;
        if !source_meta.is_file() {
            return Err(ImportError::InvalidInput(format!(
                "source path `{}` is not a regular file",
                canonical_source.display()
            )));
        }
        if source_meta.len() == 0 {
            return Err(ImportError::InvalidInput(format!(
                "source file `{}` is empty (0 bytes)",
                canonical_source.display()
            )));
        }

        let ext = canonical_source
            .extension()
            .and_then(|e| e.to_str())
            .ok_or_else(|| {
                ImportError::InvalidInput(format!(
                    "source file `{}` has no extension",
                    canonical_source.display()
                ))
            })?;

        let dest_path = jellyfin_destination_path(&canonical_library_root, &request.naming, ext)?;
        let stage_path = stage_path_for(&dest_path, &request.job_id)?;
        ensure_contained_within(&canonical_library_root, &stage_path)?;

        let _dest_guard = self.lock_destination(&dest_path).await;

        if !request.replace_existing && std::fs::symlink_metadata(&dest_path).is_ok() {
            return Err(ImportError::DestinationExists { path: dest_path });
        }
        if std::fs::symlink_metadata(&stage_path).is_ok() {
            return Err(ImportError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("stage path `{}` already exists", stage_path.display()),
            )));
        }

        let mut machine = ImportMachine::planned(
            request.job_id.clone(),
            request.target.clone(),
            request.download_id.clone(),
            request.media_file_id.clone(),
            canonical_source.to_string_lossy().into_owned(),
            stage_path.to_string_lossy().into_owned(),
            dest_path.to_string_lossy().into_owned(),
            request.mode,
            request.required_subtitle_languages.clone(),
            Utc::now(),
        );
        self.store
            .upsert_import_journal(&machine.to_journal())
            .await?;

        let (source_size, source_crc32) = match crc32_file_async(canonical_source.clone()).await {
            Ok(res) => res,
            Err(err) => {
                self.fail_step_and_cleanup(&mut machine, &stage_path, err.to_string(), false)
                    .await;
                return Err(err);
            }
        };

        let _ = machine.transition(
            ImportEvent::BeginStaging {
                source_size_bytes: source_size,
                source_crc32,
            },
            Utc::now(),
        )?;
        self.store
            .upsert_import_journal(&machine.to_journal())
            .await?;

        let src_for_acquire = canonical_source.clone();
        let stage_for_acquire = stage_path.clone();
        let mode = request.mode;
        let acquired = match tokio::task::spawn_blocking(move || {
            acquire_stage_blocking(&src_for_acquire, &stage_for_acquire, mode)
        })
        .await
        .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())))?
        {
            Ok(stage_handle) => stage_handle,
            Err(err) => {
                self.fail_step_and_cleanup(&mut machine, &stage_path, err.to_string(), false)
                    .await;
                return Err(err);
            }
        };

        let crash_mid_write = matches!(
            self.fault_hook.check(FaultPoint::MidStageWrite),
            FaultAction::Crash
        );

        let src_for_stage = canonical_source.clone();
        let stage_for_write = stage_path.clone();
        let stage_res = tokio::task::spawn_blocking(move || {
            populate_stage_blocking(&src_for_stage, &stage_for_write, acquired, crash_mid_write)
        })
        .await
        .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())))?;

        if let Err(err) = stage_res {
            if matches!(err, ImportError::FaultInjected { .. }) {
                return Err(err);
            }
            self.fail_step_and_cleanup(&mut machine, &stage_path, err.to_string(), true)
                .await;
            return Err(err);
        }

        if matches!(
            self.fault_hook.check(FaultPoint::CorruptStagedFile),
            FaultAction::CorruptStageByte
        ) {
            let corrupt_path = stage_path.clone();
            tokio::task::spawn_blocking(move || corrupt_first_byte_blocking(&corrupt_path))
                .await
                .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())))??;
        }

        let _ = machine.transition(ImportEvent::Staged, Utc::now())?;
        self.store
            .upsert_import_journal(&machine.to_journal())
            .await?;

        let (staged_size, staged_crc32) = match crc32_file_async(stage_path.clone()).await {
            Ok(res) => res,
            Err(err) => {
                self.fail_step_and_cleanup(&mut machine, &stage_path, err.to_string(), true)
                    .await;
                return Err(err);
            }
        };

        let verify_effects = machine.transition(
            ImportEvent::Verified {
                staged_size_bytes: staged_size,
                staged_crc32,
            },
            Utc::now(),
        )?;

        if verify_effects.contains(&ImportEffect::CleanupStageFile) {
            self.store
                .upsert_import_journal(&machine.to_journal())
                .await?;
            self.cleanup_stage_and_empty_dirs(&stage_path)?;
            let _ = machine.transition(ImportEvent::CleanupComplete, Utc::now())?;
            self.store
                .upsert_import_journal(&machine.to_journal())
                .await?;
            return Err(ImportError::ChecksumMismatch {
                expected: source_crc32,
                actual: staged_crc32,
                expected_size: source_size,
                actual_size: staged_size,
            });
        }

        self.store
            .upsert_import_journal(&machine.to_journal())
            .await?;

        if matches!(
            self.fault_hook.check(FaultPoint::BeforePublishRename),
            FaultAction::Crash
        ) {
            return Err(ImportError::FaultInjected {
                stage: "before_publish_rename",
            });
        }

        let stage_for_rename = stage_path.clone();
        let dest_for_rename = dest_path.clone();
        let replace_existing = request.replace_existing;
        if let Err(failure) = tokio::task::spawn_blocking(move || {
            publish_staged_file(&stage_for_rename, &dest_for_rename, replace_existing)
        })
        .await
        .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())))?
        {
            match failure {
                PublishFailure::NotPublished(err) => {
                    self.fail_step_and_cleanup(&mut machine, &stage_path, err.to_string(), true)
                        .await;
                    return Err(err);
                }
                PublishFailure::AfterPublish(err) => {
                    return Err(err);
                }
            }
        }

        if matches!(
            self.fault_hook.check(FaultPoint::AfterRenameBeforeDbCommit),
            FaultAction::Crash
        ) {
            return Err(ImportError::FaultInjected {
                stage: "after_rename_before_db_commit",
            });
        }

        let probe = probe_file_async(dest_path.clone(), self.probe_config).await?;
        let media_file = MediaFile {
            id: request.media_file_id.clone(),
            path: dest_path.to_string_lossy().into_owned(),
            size_bytes: staged_size,
            crc32: Some(staged_crc32),
            jellyfin_item_id: None,
            probe: probe.summary.clone(),
            imported_at: Utc::now(),
        };

        let (mut saved_file, event) = self
            .store
            .import_media_file_atomic_with_job(
                &request.target,
                request.download_id.as_deref(),
                &media_file,
                &request.required_subtitle_languages,
                Some(&request.job_id),
            )
            .await?;

        if matches!(
            self.fault_hook
                .check(FaultPoint::AfterDbCommitBeforeSourceCleanup),
            FaultAction::Crash
        ) {
            return Err(ImportError::FaultInjected {
                stage: "after_db_commit_before_source_cleanup",
            });
        }

        let jellyfin_sync_warning = self.sync_media_server(&mut saved_file).await;

        if request.mode.removes_source() {
            self.cleanup_source_if_move(&canonical_source)?;
        }

        let _ = machine.transition(ImportEvent::Committed, Utc::now())?;
        self.store
            .upsert_import_journal(&machine.to_journal())
            .await?;

        Ok(ImportOutcome {
            job_id: request.job_id,
            media_file: saved_file,
            probe,
            event,
            crc32: staged_crc32,
            mode: request.mode,
            jellyfin_sync_warning,
        })
    }

    pub async fn recover_pending_imports(&self) -> ImportResult<Vec<RecoveryResult>> {
        let pending = self.store.list_pending_import_journals().await?;
        let mut results = Vec::with_capacity(pending.len());

        for snapshot in pending {
            let dest_path = PathBuf::from(&snapshot.dest_path);
            let _dest_guard = self.lock_destination(&dest_path).await;

            let Some(record) = self.store.get_import_journal(&snapshot.id).await? else {
                continue;
            };
            if matches!(
                record.state,
                ImportJournalState::Committed
                    | ImportJournalState::RolledBack
                    | ImportJournalState::Failed
            ) {
                continue;
            }

            let expected_size = record.source_size_bytes;
            let expected_crc = record.source_crc32;
            let mut machine = ImportMachine::from_journal(record);

            let stage_path = PathBuf::from(&machine.stage_path);
            let dest_path = PathBuf::from(&machine.dest_path);
            let source_path = PathBuf::from(&machine.source_path);

            let stage_contained =
                ensure_contained_in_any_root(&self.roots.library_roots, &stage_path).ok();
            let dest_contained =
                ensure_contained_in_any_root(&self.roots.library_roots, &dest_path).ok();

            let stage_exists = stage_contained.as_ref().is_some_and(|p| p.exists());
            let dest_exists = dest_contained.as_ref().is_some_and(|p| p.exists());

            let stage_blocks_dest_ownership = match (&stage_contained, &dest_contained) {
                (Some(stage_p), Some(dest_p)) if stage_exists && dest_exists => {
                    !files_share_inode(stage_p, dest_p)
                }
                _ => false,
            };

            let verified_dest_digest = if dest_exists && !stage_blocks_dest_ownership {
                if let (Some(dest_p), Some(exp_sz), Some(exp_crc)) =
                    (dest_contained.clone(), expected_size, expected_crc)
                {
                    match crc32_file_async(dest_p).await {
                        Ok((actual_sz, actual_crc))
                            if actual_sz == exp_sz && actual_crc == exp_crc =>
                        {
                            Some((actual_sz, actual_crc))
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let dest_verified_this_job = verified_dest_digest.is_some();

            let committed_record = self
                .store
                .get_media_file_commit_record(&machine.media_file_id)
                .await?;
            let db_committed_this_job = match &committed_record {
                Some((mf, Some(committed_job_id))) => {
                    committed_job_id == &machine.job_id
                        && expected_size.is_some_and(|sz| mf.size_bytes == sz)
                        && expected_crc.is_some_and(|crc| mf.crc32 == Some(crc))
                        && mf.path == machine.dest_path
                }
                _ => false,
            };

            let effects = machine.transition(
                ImportEvent::Recover(RecoveryObservation {
                    stage_exists,
                    dest_exists,
                    dest_verified_this_job,
                    db_committed_this_job,
                }),
                Utc::now(),
            )?;

            let mut action = match machine.state.journal_state() {
                ImportJournalState::RolledBack | ImportJournalState::RollingBack => {
                    RecoveryAction::RolledBack
                }
                ImportJournalState::Committed => RecoveryAction::FinalizedCleanup,
                ImportJournalState::Failed | ImportJournalState::Aborting => {
                    RecoveryAction::MarkedFailed
                }
                _ => RecoveryAction::ResumedCommit,
            };
            let mut jellyfin_sync_warning = None;

            if matches!(action, RecoveryAction::FinalizedCleanup)
                && let Some((mut committed_mf, _)) = committed_record
                && committed_mf.jellyfin_item_id.is_none()
            {
                jellyfin_sync_warning = self.sync_media_server(&mut committed_mf).await;
            }

            for effect in effects {
                match effect {
                    ImportEffect::CleanupStageFile => {
                        if stage_contained.is_some() {
                            self.cleanup_stage_and_empty_dirs(&stage_path)?;
                        }
                        if matches!(
                            machine.state.journal_state(),
                            ImportJournalState::Aborting | ImportJournalState::RollingBack
                        ) {
                            let _ = machine.transition(ImportEvent::CleanupComplete, Utc::now())?;
                            self.store
                                .upsert_import_journal(&machine.to_journal())
                                .await?;
                        }
                    }
                    ImportEffect::CleanupSourceIfMove => {
                        if machine.mode.removes_source() && source_path.exists() {
                            self.cleanup_source_if_move(&source_path)?;
                        }
                    }
                    ImportEffect::ResumeDbCommitAndCleanup => {
                        let dest_resolved =
                            dest_contained
                                .clone()
                                .ok_or_else(|| ImportError::PathContainment {
                                    path: dest_path.clone(),
                                })?;
                        let probe =
                            probe_file_async(dest_resolved.clone(), self.probe_config).await?;
                        let (size_bytes, crc32) = match verified_dest_digest {
                            Some(digest) => digest,
                            None => crc32_file_async(dest_resolved.clone()).await?,
                        };
                        let media_file = MediaFile {
                            id: machine.media_file_id.clone(),
                            path: dest_resolved.to_string_lossy().into_owned(),
                            size_bytes,
                            crc32: Some(crc32),
                            jellyfin_item_id: None,
                            probe: probe.summary,
                            imported_at: Utc::now(),
                        };
                        let (mut saved_file, _) = self
                            .store
                            .import_media_file_atomic_with_job(
                                &machine.target,
                                machine.download_id.as_deref(),
                                &media_file,
                                &machine.required_subtitle_languages,
                                Some(&machine.job_id),
                            )
                            .await?;
                        jellyfin_sync_warning = self.sync_media_server(&mut saved_file).await;
                        if machine.mode.removes_source() && source_path.exists() {
                            self.cleanup_source_if_move(&source_path)?;
                        }
                        let _ = machine.transition(ImportEvent::Committed, Utc::now())?;
                        self.store
                            .upsert_import_journal(&machine.to_journal())
                            .await?;
                        action = RecoveryAction::ResumedCommit;
                    }
                    ImportEffect::PersistJournal => {
                        self.store
                            .upsert_import_journal(&machine.to_journal())
                            .await?;
                    }
                }
            }

            results.push(RecoveryResult {
                job_id: machine.job_id,
                media_file_id: machine.media_file_id,
                final_state: machine.state.journal_state(),
                action,
                jellyfin_sync_warning,
            });
        }

        Ok(results)
    }
}
