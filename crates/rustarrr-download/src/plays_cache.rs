use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use librqbit::TorrentStatsState;
use rustarrr_policy::{
    DEFAULT_PLAYS_CACHE_CAP_BYTES, EvictionPlan, PlayCacheEntry, PlaysCacheInput, PlaysCachePolicy,
};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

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

pub struct PlayStreamSession {
    play_id: String,
    torrent_id: String,
    stream: SequentialFileStream,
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

    pub fn into_stream(self) -> SequentialFileStream {
        self.stream
    }
}

struct PlaysCacheState {
    entries: BTreeMap<String, PlayEntryRecord>,
    last_watched_id: Option<String>,
    paused_background_torrents: BTreeSet<String>,
}

pub struct PlaysCacheManager {
    plays_dir: PathBuf,
    cap_bytes: u64,
    bt_client: Arc<BitTorrentClient>,
    policy: PlaysCachePolicy,
    state: RwLock<PlaysCacheState>,
}

impl PlaysCacheManager {
    pub fn new(
        plays_dir: impl Into<PathBuf>,
        bt_client: Arc<BitTorrentClient>,
        cap_bytes: Option<u64>,
    ) -> DownloadResult<Self> {
        let policy = PlaysCachePolicy::new()?;
        Ok(Self {
            plays_dir: plays_dir.into(),
            cap_bytes: cap_bytes.unwrap_or(DEFAULT_PLAYS_CACHE_CAP_BYTES),
            bt_client,
            policy,
            state: RwLock::new(PlaysCacheState {
                entries: BTreeMap::new(),
                last_watched_id: None,
                paused_background_torrents: BTreeSet::new(),
            }),
        })
    }

    pub fn plays_dir(&self) -> &Path {
        &self.plays_dir
    }

    pub fn cap_bytes(&self) -> u64 {
        self.cap_bytes
    }

    pub async fn register_entry(&self, record: PlayEntryRecord) {
        let mut guard = self.state.write().await;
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
    }

    pub async fn set_kept(&self, play_id: &str, kept: bool) -> DownloadResult<()> {
        let mut guard = self.state.write().await;
        let entry = guard
            .entries
            .get_mut(play_id)
            .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
        entry.kept = kept;
        Ok(())
    }

    pub async fn mark_watched(&self, play_id: &str, watched_at: i64) -> DownloadResult<()> {
        let mut guard = self.state.write().await;
        let entry = guard
            .entries
            .get_mut(play_id)
            .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
        entry.last_watched_at = watched_at;
        guard.last_watched_id = Some(play_id.to_owned());
        Ok(())
    }

    pub async fn entries(&self) -> Vec<PlayEntryRecord> {
        self.state.read().await.entries.values().cloned().collect()
    }

    pub async fn paused_background_torrents(&self) -> Vec<String> {
        self.state
            .read()
            .await
            .paused_background_torrents
            .iter()
            .cloned()
            .collect()
    }

    pub async fn begin_playback(
        &self,
        play_id: &str,
        file_id: usize,
        watched_at: i64,
    ) -> DownloadResult<PlayStreamSession> {
        let torrent_id = {
            let mut guard = self.state.write().await;
            let entry = guard
                .entries
                .get_mut(play_id)
                .ok_or_else(|| DownloadError::NotFound(play_id.to_owned()))?;
            let tid = entry.torrent_id.clone().ok_or_else(|| {
                DownloadError::InvalidConfig(format!(
                    "play entry `{play_id}` has no associated BitTorrent handle"
                ))
            })?;
            entry.actively_playing = true;
            entry.last_watched_at = watched_at;
            guard.last_watched_id = Some(play_id.to_owned());
            tid
        };

        let bg_to_pause: Vec<String> = self.bt_client.session().with_torrents(|iter| {
            iter.filter_map(|(_, handle)| {
                let hash = handle.info_hash().as_string();
                if hash == torrent_id {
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
            if self.bt_client.pause_torrent(&hash).await.is_ok() {
                newly_paused.push(hash);
            }
        }
        if !newly_paused.is_empty() {
            let mut guard = self.state.write().await;
            guard.paused_background_torrents.extend(newly_paused);
        }

        if let Some(handle) = self.bt_client.get_handle(&torrent_id)
            && matches!(
                handle.stats().state,
                TorrentStatsState::Paused | TorrentStatsState::Initializing { paused: true }
            )
        {
            let _ = self.bt_client.unpause_torrent(&torrent_id).await;
        }

        let stream = match self.bt_client.open_file_stream(&torrent_id, file_id).await {
            Ok(stream) => stream,
            Err(err) => {
                let _ = self.end_playback(play_id).await;
                return Err(DownloadError::Extension(err));
            }
        };

        Ok(PlayStreamSession {
            play_id: play_id.to_owned(),
            torrent_id,
            stream,
        })
    }

    pub async fn end_playback(&self, play_id: &str) -> DownloadResult<()> {
        let to_resume: Vec<String> = {
            let mut guard = self.state.write().await;
            if let Some(entry) = guard.entries.get_mut(play_id) {
                entry.actively_playing = false;
            }
            let any_active = guard.entries.values().any(|e| e.actively_playing);
            if any_active {
                Vec::new()
            } else {
                guard.paused_background_torrents.iter().cloned().collect()
            }
        };

        if !to_resume.is_empty() {
            let mut resumed = Vec::new();
            for hash in to_resume {
                if self.bt_client.unpause_torrent(&hash).await.is_ok() {
                    resumed.push(hash);
                }
            }
            let mut guard = self.state.write().await;
            for hash in resumed {
                guard.paused_background_torrents.remove(&hash);
            }
        }
        Ok(())
    }

    pub async fn enforce_cap(&self) -> DownloadResult<EvictionOutcome> {
        let (input, evict_candidates) = {
            let guard = self.state.read().await;
            let entries: Vec<PlayCacheEntry> = guard
                .entries
                .values()
                .map(|record| PlayCacheEntry {
                    id: record.id.clone(),
                    size_bytes: record.size_bytes,
                    last_watched_at: record.last_watched_at,
                    is_last_watched: guard.last_watched_id.as_deref() == Some(record.id.as_str()),
                    kept: record.kept,
                    actively_playing: record.actively_playing,
                })
                .collect();
            (
                PlaysCacheInput {
                    cap_bytes: self.cap_bytes,
                    entries,
                },
                guard.entries.clone(),
            )
        };

        let plan = self.policy.plan_evictions(&input)?;
        let mut deleted_paths = Vec::new();

        for evict_id in &plan.evict_ids {
            let Some(record) = evict_candidates.get(evict_id) else {
                continue;
            };
            if let Some(tid) = &record.torrent_id
                && self.bt_client.get_handle(tid).is_some()
            {
                let _ = self.bt_client.remove_torrent(tid, true).await;
            }
            if tokio::fs::try_exists(&record.file_path)
                .await
                .unwrap_or(false)
            {
                let meta = tokio::fs::metadata(&record.file_path)
                    .await
                    .map_err(|e| DownloadError::Io(format!("failed inspecting play path: {e}")))?;
                if meta.is_dir() {
                    tokio::fs::remove_dir_all(&record.file_path)
                        .await
                        .map_err(|e| {
                            DownloadError::Io(format!("failed removing play directory: {e}"))
                        })?;
                } else {
                    tokio::fs::remove_file(&record.file_path)
                        .await
                        .map_err(|e| {
                            DownloadError::Io(format!("failed removing play file: {e}"))
                        })?;
                }
            }
            deleted_paths.push(record.file_path.clone());
        }

        if !plan.evict_ids.is_empty() {
            let mut guard = self.state.write().await;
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
