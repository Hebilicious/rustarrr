use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, Weak};

use chrono::Utc;
use crc_turbo::{CrcAlgorithm, Digest};
use rustarrr_domain::{DownloadState, MediaFile, MediaServer};
use rustarrr_store::{EventRecord, ImportJournalState, MediaTarget, Store};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::error::{ImportError, ImportResult, PackCleanupFailure};
use crate::machine::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, PackImportEffect, PackImportEvent,
    PackImportMachine, PackImportState, RecoveryObservation,
};
use crate::naming::{
    JellyfinProviderId, MediaNaming, ensure_contained_in_any_root, ensure_contained_within,
    find_containing_root, jellyfin_destination_path_with_provider_id, prune_empty_ancestors,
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

fn has_video_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower_ext = ext.to_ascii_lowercase();
    IMPORTABLE_VIDEO_EXTENSIONS
        .iter()
        .any(|candidate| *candidate == lower_ext)
}

fn is_sample_or_promo_video_path(path: &Path) -> bool {
    if !has_video_extension(path) {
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
            return true;
        }
    }
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    if PROMO_CLIP_STEMS.contains(&stem) {
        return true;
    }
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| SAMPLE_PATH_MARKERS.contains(&token))
}

fn is_importable_video_path(path: &Path) -> bool {
    has_video_extension(path) && !is_sample_or_promo_video_path(path)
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

#[derive(Debug, Clone)]
pub struct PackImportItem {
    pub job_id: String,
    pub target: MediaTarget,
    pub media_file_id: String,
    pub source_path: PathBuf,
    pub naming: MediaNaming,
    pub required_subtitle_languages: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct PackImportRequest {
    pub source_dir: PathBuf,
    pub download_id: Option<String>,
    pub library_root: PathBuf,
    pub provider_id: Option<JellyfinProviderId>,
    pub mode: ImportMode,
    pub replace_existing: bool,
    pub items: Vec<PackImportItem>,
}

#[derive(Debug, Clone)]
pub struct PackImportOutcome {
    pub committed: Vec<ImportOutcome>,
    pub source_cleaned: bool,
    pub removed_source_files: Vec<PathBuf>,
    pub pruned_source_dirs: Vec<PathBuf>,
    pub rescanned_directories: Vec<PathBuf>,
    pub jellyfin_sync_warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostCommitPolicy {
    ImmediateSyncAndCleanup,
    DeferToPackFinalization,
}

struct ValidatedPackItem {
    job_id: String,
    target: MediaTarget,
    media_file_id: String,
    canonical_source: PathBuf,
    naming: MediaNaming,
    required_subtitle_languages: Vec<String>,
}

struct ValidatedPack {
    download_root: PathBuf,
    canonical_source_dir: PathBuf,
    canonical_library_root: PathBuf,
    items: Vec<ValidatedPackItem>,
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

fn crc32_open_file(file: &mut File) -> ImportResult<(u64, u32)> {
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

pub fn crc32_file(path: &Path) -> ImportResult<(u64, u32)> {
    let mut file = File::open(path)?;
    crc32_open_file(&mut file)
}

fn verify_and_remove_committed_source(
    canonical_source_dir: &Path,
    source: &Path,
    expected_size: u64,
    expected_crc: u32,
) -> ImportResult<PathBuf> {
    let meta = match std::fs::symlink_metadata(source) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(source.to_path_buf());
        }
        Err(err) => return Err(err.into()),
    };
    if meta.file_type().is_symlink() {
        return Err(ImportError::PathContainment {
            path: source.to_path_buf(),
        });
    }
    let resolved = ensure_contained_within(canonical_source_dir, source)?;
    let mut file = File::open(&resolved)?;
    let opened_meta = file.metadata()?;
    let (actual_size, actual_crc) = crc32_open_file(&mut file)?;
    if actual_size != expected_size || actual_crc != expected_crc {
        return Err(ImportError::ChecksumMismatch {
            expected: expected_crc,
            actual: actual_crc,
            expected_size,
            actual_size,
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let current_meta = std::fs::symlink_metadata(&resolved)?;
        if current_meta.file_type().is_symlink()
            || current_meta.dev() != opened_meta.dev()
            || current_meta.ino() != opened_meta.ino()
            || current_meta.len() != expected_size
        {
            return Err(ImportError::InvalidInput(format!(
                "source `{}` changed during cleanup verification",
                resolved.display()
            )));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = opened_meta;
    }
    drop(file);
    remove_file_if_exists(&resolved)?;
    Ok(resolved)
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

fn has_symlink_in_relative_path(base: &Path, relative: &Path) -> ImportResult<bool> {
    let mut cursor = base.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(part) => {
                cursor.push(part);
                if std::fs::symlink_metadata(&cursor)?.file_type().is_symlink() {
                    return Ok(true);
                }
            }
            Component::CurDir => {}
            _ => return Ok(true),
        }
    }
    Ok(false)
}

fn cleanup_authorized_pack_leftovers(canonical_source_dir: &Path) -> ImportResult<Vec<PathBuf>> {
    let mut visited_dirs = Vec::new();
    let mut stack = vec![canonical_source_dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        visited_dirs.push(current.clone());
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
            if !meta.is_file() {
                continue;
            }
            let rel = path.strip_prefix(canonical_source_dir).unwrap_or(&path);
            if has_video_extension(&path) && (meta.len() == 0 || is_sample_or_promo_video_path(rel))
            {
                remove_file_if_exists(&path)?;
            }
        }
    }
    Ok(visited_dirs)
}

struct PackCleanupOutcome {
    removed_files: Vec<PathBuf>,
    remaining_files: Vec<PathBuf>,
    pruned_dirs: Vec<PathBuf>,
    error: Option<String>,
}

fn consolidated_rescan_directories(
    library_root: &Path,
    committed: &[ImportOutcome],
) -> Vec<PathBuf> {
    let mut parents_by_top_dir: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for outcome in committed {
        let dest = Path::new(&outcome.media_file.path);
        let Ok(rel) = dest.strip_prefix(library_root) else {
            if let Some(parent) = dest.parent() {
                parents_by_top_dir
                    .entry(parent.to_path_buf())
                    .or_default()
                    .insert(parent.to_path_buf());
            }
            continue;
        };
        let Some(Component::Normal(top_component)) = rel.components().next() else {
            continue;
        };
        let top_dir = library_root.join(top_component);
        let parent_dir = dest.parent().unwrap_or(&top_dir).to_path_buf();
        parents_by_top_dir
            .entry(top_dir)
            .or_default()
            .insert(parent_dir);
    }

    let mut targets = BTreeSet::new();
    for (top_dir, parent_dirs) in parents_by_top_dir {
        if parent_dirs.len() == 1
            && let Some(only_dir) = parent_dirs.into_iter().next()
        {
            targets.insert(only_dir);
        } else {
            targets.insert(top_dir);
        }
    }
    targets.into_iter().collect()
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

    async fn lookup_and_persist_jellyfin_id(
        &self,
        server: &dyn MediaServer,
        media_file: &mut MediaFile,
    ) -> Option<String> {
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

    async fn sync_media_server(&self, media_file: &mut MediaFile) -> Option<String> {
        let server = self.media_server.as_ref()?;
        if let Err(err) = server.rescan_path(&media_file.path).await {
            return Some(format!("media server rescan failed: {err}"));
        }
        self.lookup_and_persist_jellyfin_id(server.as_ref(), media_file)
            .await
    }

    async fn sync_pack_media_server(
        &self,
        library_root: &Path,
        committed: &mut [ImportOutcome],
    ) -> (Vec<PathBuf>, Vec<String>) {
        let Some(server) = self.media_server.as_ref() else {
            return (Vec::new(), Vec::new());
        };
        let rescan_dirs = consolidated_rescan_directories(library_root, committed);
        let mut rescan_errors: HashMap<PathBuf, String> = HashMap::new();
        let mut warnings = Vec::new();

        for dir in &rescan_dirs {
            let dir_str = dir.to_string_lossy();
            if let Err(err) = server.rescan_path(&dir_str).await {
                let message = format!("media server rescan failed for `{dir_str}`: {err}");
                warnings.push(message.clone());
                rescan_errors.insert(dir.clone(), message);
            }
        }

        for outcome in committed.iter_mut() {
            let dest = Path::new(&outcome.media_file.path);
            let failed_dir_warning = rescan_errors
                .iter()
                .find(|(dir, _)| dest.starts_with(dir))
                .map(|(_, msg)| msg.clone());
            if let Some(msg) = failed_dir_warning {
                outcome.jellyfin_sync_warning = Some(msg);
                continue;
            }
            if let Some(warning) = self
                .lookup_and_persist_jellyfin_id(server.as_ref(), &mut outcome.media_file)
                .await
            {
                outcome.jellyfin_sync_warning = Some(warning.clone());
                warnings.push(warning);
            }
        }

        (rescan_dirs, warnings)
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

    fn prune_pack_source_dirs(
        download_root: &Path,
        canonical_source_dir: &Path,
        parent_dirs: BTreeSet<PathBuf>,
    ) -> ImportResult<Vec<PathBuf>> {
        let mut pruned_dirs = BTreeSet::new();
        let remaining_media = discover_importable_media_files(canonical_source_dir)?;
        if remaining_media.is_empty() {
            let mut dirs = cleanup_authorized_pack_leftovers(canonical_source_dir)?;
            dirs.sort_by_key(|a| std::cmp::Reverse(a.components().count()));
            for dir in dirs {
                for pruned in prune_empty_ancestors(download_root, &dir)? {
                    pruned_dirs.insert(pruned);
                }
            }
        } else {
            let mut sorted_parents: Vec<PathBuf> = parent_dirs.into_iter().collect();
            sorted_parents.sort_by_key(|a| std::cmp::Reverse(a.components().count()));
            for parent in sorted_parents {
                for pruned in prune_empty_ancestors(canonical_source_dir, &parent)? {
                    pruned_dirs.insert(pruned);
                }
            }
        }
        Ok(pruned_dirs.into_iter().collect())
    }

    fn cleanup_pack_sources(
        &self,
        download_root: &Path,
        canonical_source_dir: &Path,
        committed_sources: &[PathBuf],
    ) -> PackCleanupOutcome {
        let mut removed_files = Vec::with_capacity(committed_sources.len());
        let mut remaining_files = Vec::new();
        let mut parent_dirs = BTreeSet::new();
        let mut error = None;

        for source in committed_sources {
            let remove_result = (|| -> ImportResult<PathBuf> {
                if let Ok(meta) = std::fs::symlink_metadata(source)
                    && meta.file_type().is_symlink()
                {
                    return Err(ImportError::PathContainment {
                        path: source.clone(),
                    });
                }
                let resolved = ensure_contained_within(canonical_source_dir, source)?;
                remove_file_if_exists(&resolved)?;
                Ok(resolved)
            })();
            match remove_result {
                Ok(resolved) => {
                    if let Some(parent) = resolved.parent() {
                        parent_dirs.insert(parent.to_path_buf());
                    }
                    removed_files.push(resolved);
                }
                Err(err) => {
                    remaining_files.push(source.clone());
                    if error.is_none() {
                        error = Some(err.to_string());
                    }
                }
            }
        }

        let mut pruned_dirs = Vec::new();
        if error.is_none() {
            match Self::prune_pack_source_dirs(download_root, canonical_source_dir, parent_dirs) {
                Ok(pruned) => pruned_dirs = pruned,
                Err(err) => error = Some(err.to_string()),
            }
        }

        PackCleanupOutcome {
            removed_files,
            remaining_files,
            pruned_dirs,
            error,
        }
    }

    async fn validate_pack_download(&self, download_id: &str) -> ImportResult<()> {
        let Some(checkpoint) = self.store.get_download_checkpoint(download_id).await? else {
            return Err(ImportError::InvalidInput(format!(
                "download `{download_id}` not found"
            )));
        };
        if checkpoint.imported {
            return Err(ImportError::InvalidInput(format!(
                "download `{download_id}` is already marked imported"
            )));
        }
        if checkpoint.item.state != DownloadState::Completed {
            return Err(ImportError::InvalidInput(format!(
                "download `{download_id}` must be completed before pack import (current state: {:?})",
                checkpoint.item.state
            )));
        }
        Ok(())
    }

    async fn finalize_pack_download(&self, download_id: &str) -> ImportResult<()> {
        let Some(mut checkpoint) = self.store.get_download_checkpoint(download_id).await? else {
            return Err(ImportError::InvalidInput(format!(
                "download `{download_id}` not found during pack finalization"
            )));
        };
        if checkpoint.imported {
            return Ok(());
        }
        checkpoint.imported = true;
        let updated = self
            .store
            .update_existing_download_checkpoint_atomic(&checkpoint, None)
            .await?;
        if updated.is_none() {
            return Err(ImportError::InvalidInput(format!(
                "download `{download_id}` was removed before pack finalization completed"
            )));
        }
        Ok(())
    }

    async fn validate_pack_request(
        &self,
        request: &PackImportRequest,
    ) -> ImportResult<ValidatedPack> {
        if request.items.is_empty() {
            return Err(ImportError::InvalidInput(
                "pack import requires at least one item".to_owned(),
            ));
        }
        if let Some(download_id) = request.download_id.as_deref() {
            self.validate_pack_download(download_id).await?;
        }
        let canonical_library_root = self.validate_library_root(&request.library_root)?;

        let (download_root, canonical_source_dir) =
            find_containing_root(&self.roots.download_roots, &request.source_dir).ok_or_else(
                || ImportError::PathContainment {
                    path: request.source_dir.clone(),
                },
            )?;

        let dir_meta = std::fs::symlink_metadata(&request.source_dir).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ImportError::InvalidInput(format!(
                    "pack source directory `{}` does not exist",
                    request.source_dir.display()
                ))
            } else {
                ImportError::Io(err)
            }
        })?;
        if dir_meta.file_type().is_symlink() {
            return Err(ImportError::PathContainment {
                path: request.source_dir.clone(),
            });
        }
        if !dir_meta.is_dir() {
            return Err(ImportError::InvalidInput(format!(
                "pack source path `{}` is not a directory",
                request.source_dir.display()
            )));
        }

        if let Some(provider_id) = &request.provider_id {
            provider_id.folder_tag()?;
        }

        let discovered: HashSet<PathBuf> = discover_importable_media_files(&canonical_source_dir)?
            .into_iter()
            .collect();

        let mut seen_job_ids = HashSet::with_capacity(request.items.len());
        let mut seen_media_file_ids = HashSet::with_capacity(request.items.len());
        let mut seen_sources = HashSet::with_capacity(request.items.len());
        let mut seen_dests = HashSet::with_capacity(request.items.len());
        let mut seen_stages = HashSet::with_capacity(request.items.len());
        let mut validated_items = Vec::with_capacity(request.items.len());

        for item in &request.items {
            let safe_job_id = sanitize_job_id(&item.job_id)?;
            if !seen_job_ids.insert(safe_job_id) {
                return Err(ImportError::InvalidInput(format!(
                    "duplicate job_id `{}` in pack import",
                    item.job_id
                )));
            }
            let trimmed_mf_id = item.media_file_id.trim();
            if trimmed_mf_id.is_empty() {
                return Err(ImportError::InvalidInput(
                    "media_file_id cannot be empty in pack import".to_owned(),
                ));
            }
            if !seen_media_file_ids.insert(trimmed_mf_id.to_owned()) {
                return Err(ImportError::InvalidInput(format!(
                    "duplicate media_file_id `{}` in pack import",
                    item.media_file_id
                )));
            }

            let raw_source = if item.source_path.is_relative() {
                canonical_source_dir.join(&item.source_path)
            } else {
                item.source_path.clone()
            };

            let canonical_source = ensure_contained_within(&canonical_source_dir, &raw_source)?;
            let raw_meta = std::fs::symlink_metadata(&raw_source).map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    ImportError::InvalidInput(format!(
                        "pack item source `{}` does not exist",
                        raw_source.display()
                    ))
                } else {
                    ImportError::Io(err)
                }
            })?;
            if raw_meta.file_type().is_symlink() {
                return Err(ImportError::InvalidInput(format!(
                    "pack item source `{}` is a symlink",
                    raw_source.display()
                )));
            }
            if let Ok(rel_to_request) = raw_source.strip_prefix(&request.source_dir)
                && has_symlink_in_relative_path(&request.source_dir, rel_to_request)?
            {
                return Err(ImportError::InvalidInput(format!(
                    "pack item source `{}` traverses a symlink inside pack directory",
                    raw_source.display()
                )));
            }
            if let Ok(rel_to_canon) = raw_source.strip_prefix(&canonical_source_dir)
                && has_symlink_in_relative_path(&canonical_source_dir, rel_to_canon)?
            {
                return Err(ImportError::InvalidInput(format!(
                    "pack item source `{}` traverses a symlink inside pack directory",
                    raw_source.display()
                )));
            }

            if !discovered.contains(&canonical_source) {
                return Err(ImportError::InvalidInput(format!(
                    "pack item source `{}` is not an importable media file (empty, sample/promo, or unsupported format)",
                    canonical_source.display()
                )));
            }
            if !seen_sources.insert(canonical_source.clone()) {
                return Err(ImportError::InvalidInput(format!(
                    "duplicate source path `{}` in pack import",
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
            let dest_path = jellyfin_destination_path_with_provider_id(
                &canonical_library_root,
                &item.naming,
                request.provider_id.as_ref(),
                ext,
            )?;
            if !seen_dests.insert(dest_path.clone()) {
                return Err(ImportError::InvalidInput(format!(
                    "duplicate destination path `{}` in pack import",
                    dest_path.display()
                )));
            }
            let stage_path = stage_path_for(&dest_path, &item.job_id)?;
            ensure_contained_within(&canonical_library_root, &stage_path)?;
            if !seen_stages.insert(stage_path.clone()) {
                return Err(ImportError::InvalidInput(format!(
                    "duplicate stage path `{}` in pack import",
                    stage_path.display()
                )));
            }

            if !request.replace_existing && std::fs::symlink_metadata(&dest_path).is_ok() {
                return Err(ImportError::DestinationExists { path: dest_path });
            }
            if std::fs::symlink_metadata(&stage_path).is_ok() {
                return Err(ImportError::Io(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("stage path `{}` already exists", stage_path.display()),
                )));
            }

            validated_items.push(ValidatedPackItem {
                job_id: item.job_id.clone(),
                target: item.target.clone(),
                media_file_id: item.media_file_id.clone(),
                canonical_source,
                naming: item.naming.clone(),
                required_subtitle_languages: item.required_subtitle_languages.clone(),
            });
        }

        Ok(ValidatedPack {
            download_root,
            canonical_source_dir,
            canonical_library_root,
            items: validated_items,
        })
    }

    pub async fn import_file(&self, request: ImportRequest) -> ImportResult<ImportOutcome> {
        self.import_file_inner(request, None, PostCommitPolicy::ImmediateSyncAndCleanup)
            .await
    }

    pub async fn import_file_with_provider_id(
        &self,
        request: ImportRequest,
        provider_id: Option<&JellyfinProviderId>,
    ) -> ImportResult<ImportOutcome> {
        self.import_file_inner(
            request,
            provider_id,
            PostCommitPolicy::ImmediateSyncAndCleanup,
        )
        .await
    }

    pub async fn import_pack_directory(
        &self,
        request: PackImportRequest,
    ) -> ImportResult<PackImportOutcome> {
        let mut pack_machine = PackImportMachine::new(request.mode, request.download_id.is_some());
        let validated = match self.validate_pack_request(&request).await {
            Ok(validated) => validated,
            Err(err) => {
                let _ = pack_machine.transition(PackImportEvent::ValidationFailed {
                    reason: err.to_string(),
                });
                return Err(err);
            }
        };

        let mut pending_effects =
            pack_machine.transition(PackImportEvent::ValidationSucceeded {
                total_items: validated.items.len(),
            })?;
        let mut committed = Vec::with_capacity(validated.items.len());
        let mut rescanned_directories = Vec::new();
        let mut jellyfin_sync_warnings = Vec::new();
        let mut removed_source_files = Vec::new();
        let mut pruned_source_dirs = Vec::new();

        while !pending_effects.is_empty() {
            let mut next_effects = Vec::new();
            for effect in pending_effects {
                match effect {
                    PackImportEffect::CommitItem { index } => {
                        let item = &validated.items[index];
                        let single_req = ImportRequest {
                            job_id: item.job_id.clone(),
                            target: item.target.clone(),
                            download_id: None,
                            media_file_id: item.media_file_id.clone(),
                            source_path: item.canonical_source.clone(),
                            library_root: validated.canonical_library_root.clone(),
                            naming: item.naming.clone(),
                            mode: request.mode,
                            replace_existing: request.replace_existing,
                            required_subtitle_languages: item.required_subtitle_languages.clone(),
                        };
                        match self
                            .import_file_inner(
                                single_req,
                                request.provider_id.as_ref(),
                                PostCommitPolicy::DeferToPackFinalization,
                            )
                            .await
                        {
                            Ok(outcome) => {
                                committed.push(outcome);
                                next_effects.extend(
                                    pack_machine
                                        .transition(PackImportEvent::ItemCommitted { index })?,
                                );
                            }
                            Err(err) => {
                                let _ = pack_machine.transition(PackImportEvent::ItemFailed {
                                    index,
                                    reason: err.to_string(),
                                });
                                return Err(ImportError::PackItemFailed {
                                    failed_job_id: item.job_id.clone(),
                                    failed_source_path: item.canonical_source.clone(),
                                    committed,
                                    source: Box::new(err),
                                });
                            }
                        }
                    }
                    PackImportEffect::MarkDownloadImported => {
                        let download_id = request.download_id.as_deref().ok_or_else(|| {
                            ImportError::InvalidInput(
                                "missing download_id during pack download finalization".to_owned(),
                            )
                        })?;
                        match self.finalize_pack_download(download_id).await {
                            Ok(()) => {
                                next_effects.extend(
                                    pack_machine.transition(PackImportEvent::DownloadFinalized)?,
                                );
                            }
                            Err(err) => {
                                let remaining_source_files: Vec<PathBuf> = validated
                                    .items
                                    .iter()
                                    .map(|item| item.canonical_source.clone())
                                    .collect();
                                let message = err.to_string();
                                let _ = pack_machine.transition(
                                    PackImportEvent::DownloadFinalizationFailed {
                                        reason: message.clone(),
                                    },
                                );
                                return Err(ImportError::PackCleanupFailed {
                                    failure: Box::new(PackCleanupFailure {
                                        source_dir: validated.canonical_source_dir.clone(),
                                        committed,
                                        removed_source_files,
                                        remaining_source_files,
                                        pruned_source_dirs,
                                        rescanned_directories,
                                        jellyfin_sync_warnings,
                                        message,
                                        retry_machine: None,
                                    }),
                                });
                            }
                        }
                    }
                    PackImportEffect::RescanConsolidatedDirectories => {
                        let (dirs, warnings) = self
                            .sync_pack_media_server(
                                &validated.canonical_library_root,
                                &mut committed,
                            )
                            .await;
                        rescanned_directories = dirs;
                        jellyfin_sync_warnings = warnings;
                        next_effects
                            .extend(pack_machine.transition(PackImportEvent::RescanFinished)?);
                    }
                    PackImportEffect::CleanupPackSources => {
                        let committed_sources: Vec<PathBuf> = validated
                            .items
                            .iter()
                            .map(|item| item.canonical_source.clone())
                            .collect();
                        let cleanup = self.cleanup_pack_sources(
                            &validated.download_root,
                            &validated.canonical_source_dir,
                            &committed_sources,
                        );
                        if let Some(message) = cleanup.error {
                            let _ = pack_machine.transition(PackImportEvent::SourceCleanupFailed {
                                remaining_sources: cleanup.remaining_files.len(),
                                reason: message.clone(),
                            });
                            return Err(ImportError::PackCleanupFailed {
                                failure: Box::new(PackCleanupFailure {
                                    source_dir: validated.canonical_source_dir.clone(),
                                    committed,
                                    removed_source_files: cleanup.removed_files,
                                    remaining_source_files: cleanup.remaining_files,
                                    pruned_source_dirs: cleanup.pruned_dirs,
                                    rescanned_directories,
                                    jellyfin_sync_warnings,
                                    message,
                                    retry_machine: Some(pack_machine),
                                }),
                            });
                        }
                        removed_source_files = cleanup.removed_files;
                        pruned_source_dirs = cleanup.pruned_dirs;
                        next_effects
                            .extend(pack_machine.transition(PackImportEvent::SourcesCleaned)?);
                    }
                }
            }
            pending_effects = next_effects;
        }

        let source_cleaned = matches!(
            pack_machine.state,
            PackImportState::Completed {
                source_cleaned: true,
                ..
            }
        );

        Ok(PackImportOutcome {
            committed,
            source_cleaned,
            removed_source_files,
            pruned_source_dirs,
            rescanned_directories,
            jellyfin_sync_warnings,
        })
    }

    pub async fn retry_pack_source_cleanup(
        &self,
        failure: PackCleanupFailure,
    ) -> ImportResult<PackImportOutcome> {
        let mut pack_machine = failure.retry_machine.ok_or_else(|| {
            ImportError::InvalidInput(
                "pack failure is not eligible for source cleanup retry".to_owned(),
            )
        })?;
        let effects = pack_machine.transition(PackImportEvent::RetrySourceCleanup)?;
        debug_assert_eq!(effects, vec![PackImportEffect::CleanupPackSources]);

        let source_dir = failure.source_dir;
        let committed = failure.committed;
        let mut all_removed = failure.removed_source_files;
        let remaining_input = failure.remaining_source_files;
        let mut all_pruned: BTreeSet<PathBuf> = failure.pruned_source_dirs.into_iter().collect();
        let rescanned_directories = failure.rescanned_directories;
        let jellyfin_sync_warnings = failure.jellyfin_sync_warnings;

        let renew_failure = |mut machine: PackImportMachine,
                             remaining_source_files: Vec<PathBuf>,
                             removed_source_files: Vec<PathBuf>,
                             pruned_source_dirs: Vec<PathBuf>,
                             message: String|
         -> ImportError {
            let _ = machine.transition(PackImportEvent::SourceCleanupFailed {
                remaining_sources: remaining_source_files.len(),
                reason: message.clone(),
            });
            ImportError::PackCleanupFailed {
                failure: Box::new(PackCleanupFailure {
                    source_dir: source_dir.clone(),
                    committed: committed.clone(),
                    removed_source_files,
                    remaining_source_files,
                    pruned_source_dirs,
                    rescanned_directories: rescanned_directories.clone(),
                    jellyfin_sync_warnings: jellyfin_sync_warnings.clone(),
                    message,
                    retry_machine: Some(machine),
                }),
            }
        };

        let Some((download_root, canonical_source_dir)) =
            find_containing_root(&self.roots.download_roots, &source_dir)
        else {
            return Err(renew_failure(
                pack_machine,
                remaining_input,
                all_removed,
                all_pruned.into_iter().collect(),
                format!("path `{}` escapes configured roots", source_dir.display()),
            ));
        };

        let mut verified_committed_sources: HashMap<PathBuf, (u64, u32)> =
            HashMap::with_capacity(committed.len());
        for outcome in &committed {
            let journal = match self.store.get_import_journal(&outcome.job_id).await {
                Ok(Some(journal)) => journal,
                Ok(None) => {
                    return Err(renew_failure(
                        pack_machine,
                        remaining_input,
                        all_removed,
                        all_pruned.into_iter().collect(),
                        format!(
                            "committed pack journal `{}` not found during cleanup retry",
                            outcome.job_id
                        ),
                    ));
                }
                Err(err) => {
                    return Err(renew_failure(
                        pack_machine,
                        remaining_input,
                        all_removed,
                        all_pruned.into_iter().collect(),
                        err.to_string(),
                    ));
                }
            };
            if journal.state != ImportJournalState::Committed
                || journal.media_file_id != outcome.media_file.id
            {
                return Err(renew_failure(
                    pack_machine,
                    remaining_input,
                    all_removed,
                    all_pruned.into_iter().collect(),
                    format!(
                        "pack journal `{}` is not committed for media file `{}`",
                        outcome.job_id, outcome.media_file.id
                    ),
                ));
            }
            let (Some(expected_size), Some(expected_crc)) =
                (journal.source_size_bytes, journal.source_crc32)
            else {
                return Err(renew_failure(
                    pack_machine,
                    remaining_input,
                    all_removed,
                    all_pruned.into_iter().collect(),
                    format!(
                        "committed pack journal `{}` is missing source checksum metadata",
                        outcome.job_id
                    ),
                ));
            };
            verified_committed_sources.insert(
                PathBuf::from(journal.source_path),
                (expected_size, expected_crc),
            );
        }

        let mut still_remaining = Vec::new();
        let mut parent_dirs = BTreeSet::new();
        let mut first_error = None;

        for remaining in remaining_input {
            let Some(&(expected_size, expected_crc)) = verified_committed_sources.get(&remaining)
            else {
                if first_error.is_none() {
                    first_error = Some(format!(
                        "refusing to delete unverified source `{}` during pack cleanup retry",
                        remaining.display()
                    ));
                }
                still_remaining.push(remaining);
                continue;
            };
            let source_dir_for_blocking = canonical_source_dir.clone();
            let remaining_for_blocking = remaining.clone();
            let remove_res = tokio::task::spawn_blocking(move || {
                verify_and_remove_committed_source(
                    &source_dir_for_blocking,
                    &remaining_for_blocking,
                    expected_size,
                    expected_crc,
                )
            })
            .await
            .map_err(|err| ImportError::Io(std::io::Error::other(err.to_string())));

            match remove_res {
                Ok(Ok(resolved)) => {
                    if let Some(parent) = resolved.parent() {
                        parent_dirs.insert(parent.to_path_buf());
                    }
                    all_removed.push(resolved);
                }
                Ok(Err(err)) | Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err.to_string());
                    }
                    still_remaining.push(remaining);
                }
            }
        }

        if first_error.is_none() {
            match Self::prune_pack_source_dirs(&download_root, &canonical_source_dir, parent_dirs) {
                Ok(pruned) => all_pruned.extend(pruned),
                Err(err) => first_error = Some(err.to_string()),
            }
        }

        if let Some(message) = first_error {
            return Err(renew_failure(
                pack_machine,
                still_remaining,
                all_removed,
                all_pruned.into_iter().collect(),
                message,
            ));
        }

        let _ = pack_machine.transition(PackImportEvent::SourcesCleaned)?;
        Ok(PackImportOutcome {
            committed,
            source_cleaned: true,
            removed_source_files: all_removed,
            pruned_source_dirs: all_pruned.into_iter().collect(),
            rescanned_directories,
            jellyfin_sync_warnings,
        })
    }

    async fn import_file_inner(
        &self,
        request: ImportRequest,
        provider_id: Option<&JellyfinProviderId>,
        post_commit: PostCommitPolicy,
    ) -> ImportResult<ImportOutcome> {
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

        let dest_path = jellyfin_destination_path_with_provider_id(
            &canonical_library_root,
            &request.naming,
            provider_id,
            ext,
        )?;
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

        let journal_mode = match post_commit {
            PostCommitPolicy::ImmediateSyncAndCleanup => request.mode,
            PostCommitPolicy::DeferToPackFinalization => ImportMode::Hardlink {
                allow_copy_fallback: true,
            },
        };
        let mut machine = ImportMachine::planned(
            request.job_id.clone(),
            request.target.clone(),
            request.download_id.clone(),
            request.media_file_id.clone(),
            canonical_source.to_string_lossy().into_owned(),
            stage_path.to_string_lossy().into_owned(),
            dest_path.to_string_lossy().into_owned(),
            journal_mode,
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

        let jellyfin_sync_warning = match post_commit {
            PostCommitPolicy::ImmediateSyncAndCleanup => {
                let warning = self.sync_media_server(&mut saved_file).await;
                if request.mode.removes_source() {
                    self.cleanup_source_if_move(&canonical_source)?;
                }
                warning
            }
            PostCommitPolicy::DeferToPackFinalization => None,
        };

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
