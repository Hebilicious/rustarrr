use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use librqbit::TorrentStatsState;
use rustarrr_policy::{
    DEFAULT_PLAYS_CACHE_CAP_BYTES, EvictionPlan, PlayCacheEntry, PlaysCacheInput, PlaysCachePolicy,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::bittorrent::{BitTorrentClient, SequentialFileStream};
use crate::error::{DownloadError, DownloadResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayEntryRecord {
    pub id: String,
    pub torrent_id: Option<String>,
    pub file_path: PathBuf,
    pub size_bytes: u64,
    pub last_watched_at: i64,
    pub kept: bool,
    pub actively_playing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvictionOutcome {
    pub plan: EvictionPlan,
    pub deleted_paths: Vec<PathBuf>,
}

struct PlaysCacheState {
    entries: BTreeMap<String, PlayEntryRecord>,
    last_watched_id: Option<String>,
    active_session_counts: BTreeMap<String, usize>,
    active_torrent_counts: BTreeMap<String, usize>,
    paused_background_torrents: BTreeSet<String>,
}

impl PlaysCacheState {
    fn has_any_active_play(&self) -> bool {
        !self.active_session_counts.is_empty() || self.entries.values().any(|e| e.actively_playing)
    }

    fn is_entry_active(&self, id: &str, record: &PlayEntryRecord) -> bool {
        record.actively_playing || self.active_session_counts.get(id).copied().unwrap_or(0) > 0
    }

    fn protected_torrents(&self) -> BTreeSet<String> {
        let mut set: BTreeSet<String> = self.active_torrent_counts.keys().cloned().collect();
        for entry in self.entries.values() {
            if entry.actively_playing
                && let Some(tid) = &entry.torrent_id
            {
                set.insert(tid.clone());
            }
        }
        set
    }
}

struct PlaysCacheInner {
    plays_dir: PathBuf,
    cap_bytes: u64,
    bt_client: Arc<BitTorrentClient>,
    policy: PlaysCachePolicy,
    ops_lock: AsyncMutex<()>,
    state: StdMutex<PlaysCacheState>,
}

impl PlaysCacheInner {
    fn release_guard_session_locked(&self, play_id: &str, torrent_id: &str) -> Vec<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(count) = guard.active_session_counts.get_mut(play_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.active_session_counts.remove(play_id);
            }
        }

        if let Some(count) = guard.active_torrent_counts.get_mut(torrent_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                guard.active_torrent_counts.remove(torrent_id);
            }
        }

        if !guard.has_any_active_play() {
            guard.paused_background_torrents.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    fn clear_registered_activity_locked(&self, play_id: &str) -> Vec<String> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.entries.get_mut(play_id) {
            entry.actively_playing = false;
        }
        if !guard.has_any_active_play() {
            guard.paused_background_torrents.iter().cloned().collect()
        } else {
            Vec::new()
        }
    }

    async fn resume_background_torrents(&self, hashes: Vec<String>) {
        if hashes.is_empty() {
            return;
        }
        let mut resumed = Vec::new();
        for hash in hashes {
            if self.bt_client.unpause_torrent(&hash).await.is_ok() {
                resumed.push(hash);
            }
        }
        if !resumed.is_empty() {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for hash in resumed {
                guard.paused_background_torrents.remove(&hash);
            }
        }
    }

    async fn finish_guard_session(&self, play_id: &str, torrent_id: &str) {
        let _op_guard = self.ops_lock.lock().await;
        let to_resume = self.release_guard_session_locked(play_id, torrent_id);
        self.resume_background_torrents(to_resume).await;
    }
}

pub struct ActivePlayGuard {
    inner: Arc<PlaysCacheInner>,
    play_id: String,
    torrent_id: String,
    finished: AtomicBool,
}

impl ActivePlayGuard {
    pub fn play_id(&self) -> &str {
        &self.play_id
    }

    pub async fn finish(self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            let inner = Arc::clone(&self.inner);
            let play_id = self.play_id.clone();
            let torrent_id = self.torrent_id.clone();
            let _ = tokio::spawn(async move {
                inner.finish_guard_session(&play_id, &torrent_id).await;
            })
            .await;
        }
    }
}

impl Drop for ActivePlayGuard {
    fn drop(&mut self) {
        if !self.finished.swap(true, Ordering::SeqCst) {
            let to_resume = self
                .inner
                .release_guard_session_locked(&self.play_id, &self.torrent_id);
            if !to_resume.is_empty()
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let inner = Arc::clone(&self.inner);
                handle.spawn(async move {
                    let _op_guard = inner.ops_lock.lock().await;
                    let still_idle = {
                        let guard = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                        !guard.has_any_active_play()
                    };
                    if still_idle {
                        inner.resume_background_torrents(to_resume).await;
                    }
                });
            }
        }
    }
}

pub struct PlayStreamSession {
    play_id: String,
    torrent_id: String,
    stream: SequentialFileStream,
    guard: ActivePlayGuard,
}

impl PlayStreamSession {
    pub fn play_id(&self) -> &str {
        &self.play_id
    }

    pub fn torrent_id(&self) -> &str {
        &self.torrent_id
    }

    pub fn stream(&self) -> &SequentialFileStream {
        &self.stream
    }

    pub fn stream_mut(&mut self) -> &mut SequentialFileStream {
        &mut self.stream
    }

    pub fn into_parts(self) -> (SequentialFileStream, ActivePlayGuard) {
        (self.stream, self.guard)
    }

    pub async fn finish(self) {
        drop(self.stream);
        self.guard.finish().await;
    }
}

fn remove_unretained_children(
    dir: &Path,
    plays_dir: &Path,
    retained_paths: &[PathBuf],
    deleted_paths: &mut Vec<PathBuf>,
) -> DownloadResult<()> {
    let entries = std::fs::read_dir(dir).map_err(|e| {
        DownloadError::Io(format!("failed reading directory `{}`: {e}", dir.display()))
    })?;
    for entry_res in entries {
        let entry = entry_res
            .map_err(|e| DownloadError::Io(format!("failed reading directory entry: {e}")))?;
        let child_path = entry.path();
        let meta = std::fs::symlink_metadata(&child_path)
            .map_err(|e| DownloadError::Io(format!("failed inspecting child path: {e}")))?;
        let safe_child = if meta.file_type().is_symlink() {
            let parent = child_path.parent().ok_or_else(|| {
                DownloadError::InvalidConfig("symlink child missing parent".to_owned())
            })?;
            let canon_parent = validate_contained_path(plays_dir, parent)?;
            let name = child_path.file_name().ok_or_else(|| {
                DownloadError::InvalidConfig("symlink child missing filename".to_owned())
            })?;
            canon_parent.join(name)
        } else {
            validate_contained_path(plays_dir, &child_path)?
        };

        if retained_paths.iter().any(|r| safe_child.starts_with(r)) {
            continue;
        }

        if meta.file_type().is_dir() {
            let contains_retained = retained_paths.iter().any(|r| r.starts_with(&safe_child));
            if contains_retained {
                remove_unretained_children(&safe_child, plays_dir, retained_paths, deleted_paths)?;
                let is_empty = std::fs::read_dir(&safe_child)
                    .map(|mut it| it.next().is_none())
                    .unwrap_or(false);
                if is_empty {
                    let _ = std::fs::remove_dir(&safe_child);
                }
            } else {
                std::fs::remove_dir_all(&safe_child).map_err(|e| {
                    DownloadError::Io(format!("failed removing unretained subdirectory: {e}"))
                })?;
                deleted_paths.push(safe_child);
            }
        } else {
            std::fs::remove_file(&safe_child).map_err(|e| {
                DownloadError::Io(format!("failed removing unretained sibling file: {e}"))
            })?;
            deleted_paths.push(safe_child);
        }
    }
    Ok(())
}

fn validate_contained_path(plays_dir: &Path, candidate: &Path) -> DownloadResult<PathBuf> {
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(DownloadError::InvalidConfig(format!(
            "play path `{}` contains parent traversal",
            candidate.display()
        )));
    }

    let canon_root = std::fs::canonicalize(plays_dir).map_err(|e| {
        DownloadError::Io(format!(
            "failed canonicalizing plays_dir `{}`: {e}",
            plays_dir.display()
        ))
    })?;

    let resolved = if candidate.exists() {
        std::fs::canonicalize(candidate).map_err(|e| {
            DownloadError::Io(format!(
                "failed canonicalizing play path `{}`: {e}",
                candidate.display()
            ))
        })?
    } else {
        let mut tail = Vec::new();
        let mut cursor = candidate;
        while !cursor.exists() {
            let name = cursor.file_name().ok_or_else(|| {
                DownloadError::InvalidConfig(format!(
                    "play path `{}` cannot be resolved inside plays_dir",
                    candidate.display()
                ))
            })?;
            tail.push(name.to_os_string());
            cursor = cursor.parent().ok_or_else(|| {
                DownloadError::InvalidConfig(format!(
                    "play path `{}` has no existing ancestor",
                    candidate.display()
                ))
            })?;
        }
        let mut base = std::fs::canonicalize(cursor).map_err(|e| {
            DownloadError::Io(format!(
                "failed canonicalizing ancestor `{}`: {e}",
                cursor.display()
            ))
        })?;
        for segment in tail.into_iter().rev() {
            base.push(segment);
        }
        base
    };

    if !resolved.starts_with(&canon_root) || resolved == canon_root {
        return Err(DownloadError::InvalidConfig(format!(
            "play path `{}` escapes plays_dir `{}`",
            candidate.display(),
            canon_root.display()
        )));
    }

    Ok(resolved)
}

#[derive(Clone)]
pub struct PlaysCacheManager {
    inner: Arc<PlaysCacheInner>,
}

impl PlaysCacheManager {
    pub fn new(
        plays_dir: impl Into<PathBuf>,
        bt_client: Arc<BitTorrentClient>,
        cap_bytes: Option<u64>,
    ) -> DownloadResult<Self> {
        let dir = plays_dir.into();
        std::fs::create_dir_all(&dir)
            .map_err(|e| DownloadError::Io(format!("failed creating plays_dir: {e}")))?;
        let canon_dir = std::fs::canonicalize(&dir)
            .map_err(|e| DownloadError::Io(format!("failed canonicalizing plays_dir: {e}")))?;
        let policy = PlaysCachePolicy::new()?;
        Ok(Self {
            inner: Arc::new(PlaysCacheInner {
                plays_dir: canon_dir,
                cap_bytes: cap_bytes.unwrap_or(DEFAULT_PLAYS_CACHE_CAP_BYTES),
                bt_client,
                policy,
                ops_lock: AsyncMutex::new(()),
                state: StdMutex::new(PlaysCacheState {
                    entries: BTreeMap::new(),
                    last_watched_id: None,
                    active_session_counts: BTreeMap::new(),
                    active_torrent_counts: BTreeMap::new(),
                    paused_background_torrents: BTreeSet::new(),
                }),
            }),
        })
    }

    pub fn plays_dir(&self) -> &Path {
        &self.inner.plays_dir
    }

    pub fn cap_bytes(&self) -> u64 {
        self.inner.cap_bytes
    }

    pub async fn register_entry(&self, mut record: PlayEntryRecord) -> DownloadResult<()> {
        let _op_guard = self.inner.ops_lock.lock().await;
        let canonical = validate_contained_path(&self.inner.plays_dir, &record.file_path)?;
        record.file_path = canonical;

        let to_resume = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let was_active = guard
                .entries
                .get(&record.id)
                .is_some_and(|prev| prev.actively_playing);
            let now_active = record.actively_playing;
            let is_newer_watch = match &guard.last_watched_id {
                None => true,
                Some(prev_id) => guard
                    .entries
                    .get(prev_id)
                    .is_none_or(|prev| record.last_watched_at >= prev.last_watched_at),
            };
            if is_newer_watch {
                guard.last_watched_id = Some(record.id.clone());
            }
            guard.entries.insert(record.id.clone(), record);

            if was_active && !now_active && !guard.has_any_active_play() {
                guard.paused_background_torrents.iter().cloned().collect()
            } else {
                Vec::new()
            }
        };

        self.inner.resume_background_torrents(to_resume).await;
        Ok(())
    }

    pub async fn set_kept(&self, play_id: &str, kept: bool) -> DownloadResult<()> {
        let _op_guard = self.inner.ops_lock.lock().await;
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entries
            .get_mut(play_id)
            .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
        entry.kept = kept;
        Ok(())
    }

    pub async fn mark_watched(&self, play_id: &str, watched_at: i64) -> DownloadResult<()> {
        let _op_guard = self.inner.ops_lock.lock().await;
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entries
            .get_mut(play_id)
            .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
        entry.last_watched_at = watched_at;
        guard.last_watched_id = Some(play_id.to_owned());
        Ok(())
    }

    pub async fn entries(&self) -> Vec<PlayEntryRecord> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.entries.values().cloned().collect()
    }

    pub async fn paused_background_torrents(&self) -> Vec<String> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.paused_background_torrents.iter().cloned().collect()
    }

    pub async fn active_play_ids(&self) -> Vec<String> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut ids: BTreeSet<String> = guard.active_session_counts.keys().cloned().collect();
        for entry in guard.entries.values() {
            if entry.actively_playing {
                ids.insert(entry.id.clone());
            }
        }
        ids.into_iter().collect()
    }

    pub async fn begin_playback(
        &self,
        play_id: &str,
        file_id: usize,
        watched_at: i64,
    ) -> DownloadResult<PlayStreamSession> {
        let _op_guard = self.inner.ops_lock.lock().await;

        let (torrent_id, protected_torrents, active_guard) = {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entries
                .get_mut(play_id)
                .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
            let tid = entry.torrent_id.clone().ok_or_else(|| {
                DownloadError::InvalidConfig(format!(
                    "play entry `{play_id}` has no associated BitTorrent handle"
                ))
            })?;
            entry.last_watched_at = watched_at;
            guard.last_watched_id = Some(play_id.to_owned());
            *guard
                .active_session_counts
                .entry(play_id.to_owned())
                .or_insert(0) += 1;
            *guard.active_torrent_counts.entry(tid.clone()).or_insert(0) += 1;
            guard.paused_background_torrents.remove(&tid);
            let protected = guard.protected_torrents();
            let active_guard = ActivePlayGuard {
                inner: Arc::clone(&self.inner),
                play_id: play_id.to_owned(),
                torrent_id: tid.clone(),
                finished: AtomicBool::new(false),
            };
            (tid, protected, active_guard)
        };

        let bg_to_pause: Vec<String> = self.inner.bt_client.session().with_torrents(|iter| {
            iter.filter_map(|(_, handle)| {
                let hash = handle.info_hash().as_string();
                if protected_torrents.contains(&hash) {
                    return None;
                }
                let stats = handle.stats();
                match stats.state {
                    TorrentStatsState::Live | TorrentStatsState::Initializing { paused: false } => {
                        Some(hash)
                    }
                    _ => None,
                }
            })
            .collect()
        });

        let mut newly_paused = Vec::new();
        for hash in bg_to_pause {
            if self.inner.bt_client.pause_torrent(&hash).await.is_ok() {
                newly_paused.push(hash);
            }
        }
        if !newly_paused.is_empty() {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.paused_background_torrents.extend(newly_paused);
        }

        if let Some(handle) = self.inner.bt_client.get_handle(&torrent_id)
            && matches!(
                handle.stats().state,
                TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }
            )
        {
            let _ = self.inner.bt_client.unpause_torrent(&torrent_id).await;
        }

        let stream = self
            .inner
            .bt_client
            .open_file_stream(&torrent_id, file_id)
            .await
            .map_err(DownloadError::Extension)?;

        Ok(PlayStreamSession {
            play_id: play_id.to_owned(),
            torrent_id,
            stream,
            guard: active_guard,
        })
    }

    pub async fn end_playback(&self, play_id: &str) -> DownloadResult<()> {
        let _op_guard = self.inner.ops_lock.lock().await;
        let to_resume = self.inner.clear_registered_activity_locked(play_id);
        self.inner.resume_background_torrents(to_resume).await;
        Ok(())
    }

    pub async fn enforce_cap(&self) -> DownloadResult<EvictionOutcome> {
        let _op_guard = self.inner.ops_lock.lock().await;

        let (input, evict_candidates, active_torrents) = {
            let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            let entries: Vec<PlayCacheEntry> = guard
                .entries
                .values()
                .map(|record| PlayCacheEntry {
                    id: record.id.clone(),
                    size_bytes: record.size_bytes,
                    last_watched_at: record.last_watched_at,
                    is_last_watched: guard.last_watched_id.as_deref() == Some(record.id.as_str()),
                    kept: record.kept,
                    actively_playing: guard.is_entry_active(&record.id, record),
                })
                .collect();
            let active_torrents = guard.protected_torrents();
            (
                PlaysCacheInput {
                    cap_bytes: self.inner.cap_bytes,
                    entries,
                },
                guard.entries.clone(),
                active_torrents,
            )
        };

        let plan = self.inner.policy.plan_evictions(&input)?;
        let evict_set: BTreeSet<&str> = plan.evict_ids.iter().map(String::as_str).collect();
        let retained_paths: Vec<PathBuf> = evict_candidates
            .values()
            .filter(|entry| !evict_set.contains(entry.id.as_str()))
            .filter_map(|entry| {
                validate_contained_path(&self.inner.plays_dir, &entry.file_path).ok()
            })
            .collect();

        let mut deleted_paths = Vec::new();

        for evict_id in &plan.evict_ids {
            let Some(record) = evict_candidates.get(evict_id) else {
                continue;
            };
            let safe_path = validate_contained_path(&self.inner.plays_dir, &record.file_path)?;

            if let Some(tid) = &record.torrent_id {
                let shared_with_retained = evict_candidates.values().any(|other| {
                    !evict_set.contains(other.id.as_str())
                        && other.torrent_id.as_deref() == Some(tid.as_str())
                });
                if !shared_with_retained
                    && !active_torrents.contains(tid)
                    && self.inner.bt_client.get_handle(tid).is_some()
                {
                    self.inner.bt_client.remove_torrent(tid, false).await?;
                }
            }

            let covered_by_retained = retained_paths.iter().any(|r| safe_path.starts_with(r));
            if !covered_by_retained && tokio::fs::try_exists(&safe_path).await.unwrap_or(false) {
                let meta = tokio::fs::metadata(&safe_path)
                    .await
                    .map_err(|e| DownloadError::Io(format!("failed inspecting play path: {e}")))?;
                if meta.is_dir() {
                    let contains_retained =
                        retained_paths.iter().any(|r| r.starts_with(&safe_path));
                    if contains_retained {
                        remove_unretained_children(
                            &safe_path,
                            &self.inner.plays_dir,
                            &retained_paths,
                            &mut deleted_paths,
                        )?;
                    } else {
                        tokio::fs::remove_dir_all(&safe_path).await.map_err(|e| {
                            DownloadError::Io(format!("failed removing play directory: {e}"))
                        })?;
                        deleted_paths.push(safe_path);
                    }
                } else {
                    tokio::fs::remove_file(&safe_path).await.map_err(|e| {
                        DownloadError::Io(format!("failed removing play file: {e}"))
                    })?;
                    deleted_paths.push(safe_path);
                }
            }
        }

        if !plan.evict_ids.is_empty() {
            let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            for evict_id in &plan.evict_ids {
                guard.entries.remove(evict_id);
                if guard.last_watched_id.as_deref() == Some(evict_id.as_str()) {
                    guard.last_watched_id = None;
                }
            }
        }

        Ok(EvictionOutcome {
            plan,
            deleted_paths,
        })
    }
}
