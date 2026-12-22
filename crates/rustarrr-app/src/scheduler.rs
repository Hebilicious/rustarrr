use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use futures::StreamExt;
use rustarrr_domain::{
    DownloadState as DomainDownloadState, Episode, MediaKind as DomainMediaKind, SubtitleQuery,
    Title,
};
use rustarrr_import::{ImportMode, MediaNaming, discover_importable_media_files};
use rustarrr_parse::parse_release;
use rustarrr_store::{MediaTarget, ReleaseEvaluationInput as StoreReleaseEvaluationInput};
use rustarrr_subtitles::{
    EnsureSubtitlesRequest, GuardConfig, SubtitlePipeline, SubtitlePipelineConfig, SyncConfig,
};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::bus::DomainEvent;
use crate::engines::{
    DerivedExistingRelease, ReleaseEvalContext, compute_wanted_seasons, derive_existing_release,
    evaluate_release_for_title_with_context, recorded_release_title_for_media_file,
    select_existing_media_file_for_release,
};
use crate::schema::{
    DownloadGrabInput, DownloadReleasesInput, EpisodeAiredPayload, HealthIssue, HealthSeverity,
};
use crate::shadow::{
    ShadowAppScope, ShadowCycleConfig, ShadowCycleResult, match_parsed_episode,
    match_release_to_title, run_shadow_cycle,
};
use crate::state::{AppContext, SingleFileImportParams, release_record_id};

const MAX_AUTO_IMPORT_ATTEMPTS: u32 = 5;
const MAX_AUTO_SUBTITLE_ATTEMPTS: u32 = 5;
const BASE_RETRY_BACKOFF_SECS: i64 = 30;
const MAX_RETRY_BACKOFF_SECS: i64 = 1800;

fn exponential_backoff(attempts: u32) -> chrono::Duration {
    let shift = attempts.saturating_sub(1).min(8);
    let secs = (BASE_RETRY_BACKOFF_SECS.saturating_mul(1i64 << shift)).min(MAX_RETRY_BACKOFF_SECS);
    chrono::Duration::seconds(secs)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeriodicLoopState {
    Idle,
    Running { tick_deferred: bool },
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeriodicLoopEvent {
    Tick,
    WorkFinished,
    Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeriodicLoopEffect {
    RunWork,
    CancelWork,
}

impl PeriodicLoopState {
    pub fn new() -> Self {
        Self::Idle
    }

    pub fn transition(&mut self, event: PeriodicLoopEvent) -> Vec<PeriodicLoopEffect> {
        match (*self, event) {
            (Self::Stopped, _) => Vec::new(),
            (_, PeriodicLoopEvent::Shutdown) => {
                *self = Self::Stopped;
                vec![PeriodicLoopEffect::CancelWork]
            }
            (Self::Idle, PeriodicLoopEvent::Tick) => {
                *self = Self::Running {
                    tick_deferred: false,
                };
                vec![PeriodicLoopEffect::RunWork]
            }
            (Self::Idle, PeriodicLoopEvent::WorkFinished) => Vec::new(),
            (Self::Running { .. }, PeriodicLoopEvent::Tick) => {
                *self = Self::Running {
                    tick_deferred: true,
                };
                Vec::new()
            }
            (
                Self::Running {
                    tick_deferred: false,
                },
                PeriodicLoopEvent::WorkFinished,
            ) => {
                *self = Self::Idle;
                Vec::new()
            }
            (
                Self::Running {
                    tick_deferred: true,
                },
                PeriodicLoopEvent::WorkFinished,
            ) => {
                *self = Self::Running {
                    tick_deferred: false,
                };
                vec![PeriodicLoopEffect::RunWork]
            }
        }
    }
}

impl Default for PeriodicLoopState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoImportState {
    Idle,
    Importing {
        attempts: u32,
    },
    Imported,
    Backoff {
        attempts: u32,
        retry_after: DateTime<Utc>,
        last_error: String,
    },
    Exhausted {
        attempts: u32,
        last_error: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoImportEvent {
    DownloadCompleted { now: DateTime<Utc> },
    RetryDue { now: DateTime<Utc> },
    ImportSucceeded,
    ImportSkipped,
    ImportFailed { now: DateTime<Utc>, reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoImportEffect {
    StartImport,
    RecordHealthIssue {
        cause: String,
        retry_after: Option<DateTime<Utc>>,
    },
    ClearHealthIssue,
}

#[derive(Clone, Debug)]
pub struct AutoImportTracker {
    states: BTreeMap<String, AutoImportState>,
    max_attempts: u32,
}

impl Default for AutoImportTracker {
    fn default() -> Self {
        Self::new(MAX_AUTO_IMPORT_ATTEMPTS)
    }
}

impl AutoImportTracker {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            states: BTreeMap::new(),
            max_attempts: max_attempts.max(1),
        }
    }

    pub fn state(&self, download_id: &str) -> AutoImportState {
        self.states
            .get(download_id)
            .cloned()
            .unwrap_or(AutoImportState::Idle)
    }

    pub fn transition(
        &mut self,
        download_id: &str,
        event: AutoImportEvent,
    ) -> Vec<AutoImportEffect> {
        let current = self.state(download_id);
        match (current, event) {
            (AutoImportState::Idle, AutoImportEvent::DownloadCompleted { .. })
            | (AutoImportState::Idle, AutoImportEvent::RetryDue { .. }) => {
                self.states.insert(
                    download_id.to_owned(),
                    AutoImportState::Importing { attempts: 1 },
                );
                vec![AutoImportEffect::StartImport]
            }
            (AutoImportState::Importing { .. }, AutoImportEvent::DownloadCompleted { .. })
            | (AutoImportState::Importing { .. }, AutoImportEvent::RetryDue { .. })
            | (AutoImportState::Imported, _)
            | (AutoImportState::Exhausted { .. }, _) => Vec::new(),
            (
                AutoImportState::Backoff {
                    attempts,
                    retry_after,
                    ..
                },
                AutoImportEvent::DownloadCompleted { now } | AutoImportEvent::RetryDue { now },
            ) => {
                if now >= retry_after {
                    self.states.insert(
                        download_id.to_owned(),
                        AutoImportState::Importing {
                            attempts: attempts.saturating_add(1),
                        },
                    );
                    vec![AutoImportEffect::StartImport]
                } else {
                    Vec::new()
                }
            }
            (AutoImportState::Importing { .. }, AutoImportEvent::ImportSucceeded) => {
                self.states
                    .insert(download_id.to_owned(), AutoImportState::Imported);
                vec![AutoImportEffect::ClearHealthIssue]
            }
            (AutoImportState::Importing { .. }, AutoImportEvent::ImportSkipped) => {
                self.states.remove(download_id);
                Vec::new()
            }
            (
                AutoImportState::Importing { attempts },
                AutoImportEvent::ImportFailed { now, reason },
            ) => {
                if attempts >= self.max_attempts {
                    self.states.insert(
                        download_id.to_owned(),
                        AutoImportState::Exhausted {
                            attempts,
                            last_error: reason.clone(),
                        },
                    );
                    vec![AutoImportEffect::RecordHealthIssue {
                        cause: format!("Auto-import failed after {attempts} attempts: {reason}"),
                        retry_after: None,
                    }]
                } else {
                    let retry_after = now + exponential_backoff(attempts);
                    self.states.insert(
                        download_id.to_owned(),
                        AutoImportState::Backoff {
                            attempts,
                            retry_after,
                            last_error: reason.clone(),
                        },
                    );
                    vec![AutoImportEffect::RecordHealthIssue {
                        cause: format!("Auto-import attempt {attempts} failed: {reason}"),
                        retry_after: Some(retry_after),
                    }]
                }
            }
            (AutoImportState::Idle | AutoImportState::Backoff { .. }, _) => Vec::new(),
        }
    }

    pub fn due_retries(&self, now: DateTime<Utc>) -> Vec<String> {
        self.states
            .iter()
            .filter_map(|(id, state)| match state {
                AutoImportState::Backoff { retry_after, .. } if now >= *retry_after => {
                    Some(id.clone())
                }
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoSubtitleState {
    Pending,
    Running {
        attempts: u32,
    },
    Ready,
    MissingRetry {
        attempts: u32,
        retry_after: DateTime<Utc>,
        missing_languages: Vec<String>,
    },
    Exhausted {
        attempts: u32,
        missing_languages: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoSubtitleEvent {
    MediaImported {
        now: DateTime<Utc>,
    },
    RetryDue {
        now: DateTime<Utc>,
    },
    CompletedReady,
    CompletedMissing {
        now: DateTime<Utc>,
        missing_languages: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoSubtitleEffect {
    RunSubtitles,
    RecordMissingIssue {
        missing_languages: Vec<String>,
        retry_after: Option<DateTime<Utc>>,
    },
    ClearMissingIssue,
}

#[derive(Clone, Debug)]
pub struct AutoSubtitleTracker {
    states: BTreeMap<String, AutoSubtitleState>,
    max_attempts: u32,
}

impl Default for AutoSubtitleTracker {
    fn default() -> Self {
        Self::new(MAX_AUTO_SUBTITLE_ATTEMPTS)
    }
}

impl AutoSubtitleTracker {
    pub fn new(max_attempts: u32) -> Self {
        Self {
            states: BTreeMap::new(),
            max_attempts: max_attempts.max(1),
        }
    }

    pub fn state(&self, media_file_id: &str) -> AutoSubtitleState {
        self.states
            .get(media_file_id)
            .cloned()
            .unwrap_or(AutoSubtitleState::Pending)
    }

    pub fn transition(
        &mut self,
        media_file_id: &str,
        event: AutoSubtitleEvent,
    ) -> Vec<AutoSubtitleEffect> {
        let current = self.state(media_file_id);
        match (current, event) {
            (AutoSubtitleState::Pending, AutoSubtitleEvent::MediaImported { .. })
            | (AutoSubtitleState::Pending, AutoSubtitleEvent::RetryDue { .. }) => {
                self.states.insert(
                    media_file_id.to_owned(),
                    AutoSubtitleState::Running { attempts: 1 },
                );
                vec![AutoSubtitleEffect::RunSubtitles]
            }
            (AutoSubtitleState::Running { .. }, AutoSubtitleEvent::MediaImported { .. })
            | (AutoSubtitleState::Running { .. }, AutoSubtitleEvent::RetryDue { .. })
            | (AutoSubtitleState::Ready, _)
            | (AutoSubtitleState::Exhausted { .. }, _) => Vec::new(),
            (
                AutoSubtitleState::MissingRetry {
                    attempts,
                    retry_after,
                    ..
                },
                AutoSubtitleEvent::MediaImported { now } | AutoSubtitleEvent::RetryDue { now },
            ) => {
                if now >= retry_after {
                    self.states.insert(
                        media_file_id.to_owned(),
                        AutoSubtitleState::Running {
                            attempts: attempts.saturating_add(1),
                        },
                    );
                    vec![AutoSubtitleEffect::RunSubtitles]
                } else {
                    Vec::new()
                }
            }
            (AutoSubtitleState::Running { .. }, AutoSubtitleEvent::CompletedReady) => {
                self.states
                    .insert(media_file_id.to_owned(), AutoSubtitleState::Ready);
                vec![AutoSubtitleEffect::ClearMissingIssue]
            }
            (
                AutoSubtitleState::Running { attempts },
                AutoSubtitleEvent::CompletedMissing {
                    now,
                    missing_languages,
                },
            ) => {
                if attempts >= self.max_attempts {
                    self.states.insert(
                        media_file_id.to_owned(),
                        AutoSubtitleState::Exhausted {
                            attempts,
                            missing_languages: missing_languages.clone(),
                        },
                    );
                    vec![AutoSubtitleEffect::RecordMissingIssue {
                        missing_languages,
                        retry_after: None,
                    }]
                } else {
                    let retry_after = now + exponential_backoff(attempts);
                    self.states.insert(
                        media_file_id.to_owned(),
                        AutoSubtitleState::MissingRetry {
                            attempts,
                            retry_after,
                            missing_languages: missing_languages.clone(),
                        },
                    );
                    vec![AutoSubtitleEffect::RecordMissingIssue {
                        missing_languages,
                        retry_after: Some(retry_after),
                    }]
                }
            }
            (AutoSubtitleState::Pending | AutoSubtitleState::MissingRetry { .. }, _) => Vec::new(),
        }
    }

    pub fn due_retries(&self, now: DateTime<Utc>) -> Vec<String> {
        self.states
            .iter()
            .filter_map(|(id, state)| match state {
                AutoSubtitleState::MissingRetry { retry_after, .. } if now >= *retry_after => {
                    Some(id.clone())
                }
                _ => None,
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RssSyncOutcome {
    pub feed_releases: usize,
    pub evaluated: usize,
    pub grabbed_download_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoSubtitleOutcome {
    Ready,
    Missing { missing_languages: Vec<String> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AiredCheckOutcome {
    pub newly_emitted_episodes: Vec<String>,
    pub grabbed_download_ids: Vec<String>,
}

pub async fn run_shadow_tick_once(ctx: &AppContext) -> Result<ShadowCycleResult, String> {
    let sources = ctx.import_sources().cloned();
    let cfg = ShadowCycleConfig {
        app: ShadowAppScope::All,
        radarr_history_source: sources.as_ref().and_then(|s| s.radarr.clone()),
        sonarr_history_source: sources.as_ref().and_then(|s| s.sonarr.clone()),
        ..ShadowCycleConfig::default()
    };
    let rt = ctx.indexers_lock().read().await;
    let manager = (!rt.manager.is_empty()).then_some(&rt.manager);
    run_shadow_cycle(ctx.store().as_ref(), manager, &cfg)
        .await
        .map_err(|err| err.to_string())
}

pub async fn run_rss_sync_once(ctx: &AppContext) -> Result<RssSyncOutcome, String> {
    if ctx.shadow_mode() {
        return Ok(RssSyncOutcome::default());
    }

    let report = {
        let rt = ctx.indexers_lock().read().await;
        if rt.manager.is_empty() {
            return Ok(RssSyncOutcome::default());
        }
        rt.manager.sync_feed().await
    };
    ctx.persist_indexer_outcomes(&report.outcomes).await;

    let feed_releases = report.releases.len();
    if feed_releases == 0 {
        return Ok(RssSyncOutcome::default());
    }

    let monitored_titles: Vec<Title> = ctx
        .store()
        .list_titles()
        .await
        .map_err(|err| err.to_string())?
        .into_iter()
        .filter(|t| t.monitored)
        .collect();
    if monitored_titles.is_empty() {
        return Ok(RssSyncOutcome {
            feed_releases,
            evaluated: 0,
            grabbed_download_ids: Vec::new(),
        });
    }

    let mut busy_targets = collect_busy_download_targets(ctx).await?;

    let mut releases_by_title: HashMap<String, Vec<rustarrr_domain::IndexerRelease>> =
        HashMap::new();
    for release in report.releases {
        if let Some(title) = match_release_to_title(&release.title, &monitored_titles) {
            releases_by_title
                .entry(title.id.clone())
                .or_default()
                .push(release);
        }
    }

    let mut evaluated = 0usize;
    let mut grabbed_download_ids = Vec::new();

    for title in &monitored_titles {
        let Some(matched_releases) = releases_by_title.remove(&title.id) else {
            continue;
        };
        let Ok((engine, policy_profile, original_language)) = ctx.load_policy_context(title).await
        else {
            continue;
        };
        let seasons = ctx
            .store()
            .list_seasons_for_title(&title.id)
            .await
            .unwrap_or_default();
        let episodes = ctx
            .store()
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let media_files = ctx
            .store()
            .list_media_files_for_title(&title.id)
            .await
            .unwrap_or_default();
        let title_history = ctx
            .store()
            .list_provenance_history_for_title(&title.id)
            .await
            .unwrap_or_default();
        let wanted_seasons = compute_wanted_seasons(&seasons, &episodes, &media_files, None);

        let mut derived_existing_cache: HashMap<String, DerivedExistingRelease> = HashMap::new();
        let mut batch_evals = Vec::with_capacity(matched_releases.len());
        let mut best_by_target: BTreeMap<String, (i32, String)> = BTreeMap::new();

        for rel in matched_releases {
            let pre_parsed = parse_release(&rel.title, title.kind);
            let target = if matches!(title.kind, DomainMediaKind::Series | DomainMediaKind::Anime) {
                match match_parsed_episode(&pre_parsed, &episodes) {
                    Some(ep) => {
                        if !ep.monitored {
                            continue;
                        }
                        MediaTarget::Episode { id: ep.id.clone() }
                    }
                    None => MediaTarget::Title {
                        id: title.id.clone(),
                    },
                }
            } else {
                MediaTarget::Title {
                    id: title.id.clone(),
                }
            };

            let existing_derived = select_existing_media_file_for_release(
                title.kind,
                &pre_parsed,
                &target,
                &episodes,
                &media_files,
            )
            .and_then(|mf| {
                if let Some(cached) = derived_existing_cache.get(&mf.file.id) {
                    return Some(cached.clone());
                }
                let recorded_title = recorded_release_title_for_media_file(mf, &title_history);
                let derived = derive_existing_release(
                    &engine,
                    &policy_profile,
                    title.kind,
                    &mf.file,
                    original_language.as_deref(),
                    recorded_title,
                )
                .ok()?;
                derived_existing_cache.insert(mf.file.id.clone(), derived.clone());
                Some(derived)
            });

            let Ok((parsed, decision)) = evaluate_release_for_title_with_context(
                &engine,
                &policy_profile,
                title,
                &episodes,
                &ReleaseEvalContext {
                    release_title: &rel.title,
                    size_bytes: rel.size_bytes,
                    original_language: original_language.as_deref(),
                    existing: existing_derived.as_ref(),
                    wanted_seasons: &wanted_seasons,
                },
            ) else {
                continue;
            };

            evaluated += 1;
            let target_key = match &target {
                MediaTarget::Title { id } => format!("title:{id}"),
                MediaTarget::Episode { id } => format!("episode:{id}"),
            };
            if decision.accepted && !busy_targets.contains(&target_key) {
                let replace = best_by_target
                    .get(&target_key)
                    .is_none_or(|(best_score, _)| decision.total_score > *best_score);
                if replace {
                    best_by_target.insert(target_key, (decision.total_score, rel.guid.clone()));
                }
            }

            let release_id = release_record_id(&rel.indexer_id, &rel.guid);
            batch_evals.push(StoreReleaseEvaluationInput {
                release_id,
                release: rel,
                parsed: Some(parsed),
                target,
                decision,
            });
        }

        if !batch_evals.is_empty() {
            let _ = ctx
                .store()
                .record_release_evaluations_batch(&batch_evals)
                .await;
        }

        if ctx.has_download_backend() {
            let title_key = format!("title:{}", title.id);
            for (target_key, (_, guid)) in best_by_target {
                let Some(_reservation) = ctx.try_reserve_grab_target(target_key.clone()).await
                else {
                    continue;
                };
                let current_busy = collect_busy_download_targets(ctx).await?;
                if current_busy.contains(&target_key) || current_busy.contains(&title_key) {
                    busy_targets = current_busy;
                    continue;
                }
                if let Ok(grabbed) = ctx
                    .download_grab(DownloadGrabInput {
                        title_id: title.id.clone(),
                        release_guid: guid,
                        protocol: None,
                        force: Some(false),
                    })
                    .await
                {
                    busy_targets.insert(target_key);
                    grabbed_download_ids.push(grabbed.download_id);
                }
            }
        }
    }

    Ok(RssSyncOutcome {
        feed_releases,
        evaluated,
        grabbed_download_ids,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoImportRunOutcome {
    Imported,
    AlreadyImported,
    Skipped,
}

pub async fn auto_import_download(
    ctx: &AppContext,
    download_id: &str,
) -> Result<AutoImportRunOutcome, String> {
    if ctx.shadow_mode() || !ctx.daemon_config().auto_import {
        return Ok(AutoImportRunOutcome::Skipped);
    }

    let Some(dl) = ctx
        .store()
        .get_download_with_target(download_id)
        .await
        .map_err(|err| err.to_string())?
    else {
        return Ok(AutoImportRunOutcome::Skipped);
    };
    if dl.imported {
        return Ok(AutoImportRunOutcome::AlreadyImported);
    }
    if dl.item.state != DomainDownloadState::Completed {
        return Ok(AutoImportRunOutcome::Skipped);
    }
    let Some(output_path_str) = dl.item.output_path.as_deref() else {
        return Err(format!(
            "completed download '{download_id}' has no output_path"
        ));
    };
    let Some(title_id) = dl.title_id.as_deref() else {
        return Ok(AutoImportRunOutcome::Skipped);
    };
    let Some(title) = ctx
        .store()
        .get_title(title_id)
        .await
        .map_err(|err| err.to_string())?
    else {
        return Err(format!(
            "title '{title_id}' for download '{download_id}' not found"
        ));
    };

    let source_path = PathBuf::from(output_path_str);
    let mode = ImportMode::MoveAndRemove;

    if source_path.is_dir() {
        let candidates =
            discover_importable_media_files(&source_path).map_err(|err| err.to_string())?;
        if candidates.is_empty() {
            return Err(format!(
                "no playable media files discovered in completed download directory '{}'",
                source_path.display()
            ));
        }

        if title.kind != DomainMediaKind::Movie && (dl.episode_id.is_none() || candidates.len() > 1)
        {
            ctx.import_pack_for_title(&title, &source_path, Some(download_id.to_owned()), mode)
                .await
                .map_err(|err| err.to_string())?;
            return Ok(AutoImportRunOutcome::Imported);
        }

        if candidates.len() != 1 {
            return Err(format!(
                "ambiguous download directory '{}' for '{}' contains {} playable media files",
                source_path.display(),
                title.name,
                candidates.len()
            ));
        }

        let single_file = candidates[0].clone();
        import_single_completed_file(
            ctx,
            &title,
            dl.episode_id.as_deref(),
            download_id,
            single_file,
            mode,
        )
        .await?;
        return Ok(AutoImportRunOutcome::Imported);
    }

    import_single_completed_file(
        ctx,
        &title,
        dl.episode_id.as_deref(),
        download_id,
        source_path,
        mode,
    )
    .await?;
    Ok(AutoImportRunOutcome::Imported)
}

async fn import_single_completed_file(
    ctx: &AppContext,
    title: &Title,
    episode_id: Option<&str>,
    download_id: &str,
    source_path: PathBuf,
    mode: ImportMode,
) -> Result<bool, String> {
    let episodes = ctx
        .store()
        .list_episodes_for_title(&title.id)
        .await
        .unwrap_or_default();
    let (anime_map, enriched_ids) = ctx.resolve_anime_mapping(title, &episodes).await;

    let (target, naming) = match title.kind {
        DomainMediaKind::Movie => (
            MediaTarget::Title {
                id: title.id.clone(),
            },
            MediaNaming::Movie {
                title: title.name.clone(),
                year: title.year,
            },
        ),
        DomainMediaKind::Series | DomainMediaKind::Anime => {
            let matched_ep: Option<&Episode> = episode_id
                .and_then(|eid| episodes.iter().find(|e| e.id == eid))
                .or_else(|| {
                    let filename = source_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default();
                    let parsed = parse_release(filename, title.kind);
                    if let Some(ref map) = anime_map {
                        let resolved = map.resolve_release(&parsed);
                        if let Some(mapped) = resolved.episodes.first()
                            && let Some(ep) = episodes.iter().find(|e| {
                                e.season_number == mapped.tvdb_season
                                    && e.episode_number == mapped.tvdb_episode
                            })
                        {
                            return Some(ep);
                        }
                    }
                    match_parsed_episode(&parsed, &episodes)
                });

            if let Some(ep) = matched_ep {
                let (season_num, ep_num) = anime_map
                    .as_ref()
                    .and_then(|map| map.scene_seasonal_to_tvdb(ep.season_number, ep.episode_number))
                    .map(|m| (m.tvdb_season, m.tvdb_episode))
                    .unwrap_or((ep.season_number, ep.episode_number));
                (
                    MediaTarget::Episode { id: ep.id.clone() },
                    MediaNaming::Episode {
                        show: title.name.clone(),
                        season: season_num,
                        episodes: vec![ep_num],
                    },
                )
            } else {
                let filename = source_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let parsed = parse_release(filename, title.kind);
                let season_num = parsed.season.unwrap_or(1);
                let ep_nums = if !parsed.episodes.is_empty() {
                    parsed.episodes.clone()
                } else if !parsed.absolute_episodes.is_empty() {
                    parsed.absolute_episodes.clone()
                } else {
                    return Err(format!(
                        "unable to resolve episode for completed download '{download_id}' ('{filename}')"
                    ));
                };
                (
                    MediaTarget::Title {
                        id: title.id.clone(),
                    },
                    MediaNaming::Episode {
                        show: title.name.clone(),
                        season: season_num,
                        episodes: ep_nums,
                    },
                )
            }
        }
    };

    ctx.import_single_file_for_title(SingleFileImportParams {
        title,
        source_path,
        target,
        naming,
        download_id: Some(download_id.to_owned()),
        mode,
        external_ids: &enriched_ids,
    })
    .await
    .map_err(|err| err.to_string())?;
    Ok(true)
}

pub async fn auto_subtitles_for_media_file(
    ctx: &AppContext,
    media_file_id: &str,
) -> Result<AutoSubtitleOutcome, String> {
    if ctx.shadow_mode() || !ctx.daemon_config().auto_subtitles {
        return Ok(AutoSubtitleOutcome::Ready);
    }

    let Some(mf) = ctx
        .store()
        .get_media_file_record(media_file_id)
        .await
        .map_err(|err| err.to_string())?
    else {
        return Ok(AutoSubtitleOutcome::Ready);
    };

    let required = if !mf.required_subtitle_languages.is_empty() {
        mf.required_subtitle_languages.clone()
    } else if let Some(tid) = mf.title_id.as_deref() {
        ctx.required_languages_for_title(tid).await
    } else {
        Vec::new()
    };

    if required.is_empty() {
        return Ok(AutoSubtitleOutcome::Ready);
    }

    let existing_subs = ctx
        .store()
        .list_subtitles_for_media_file(&mf.file.id)
        .await
        .unwrap_or_default();
    let missing_initial: Vec<String> = required
        .iter()
        .filter(|lang| {
            !existing_subs
                .iter()
                .any(|s| &s.language == *lang && s.verified)
        })
        .cloned()
        .collect();
    if missing_initial.is_empty() {
        return Ok(AutoSubtitleOutcome::Ready);
    }

    let title = match mf.title_id.as_deref() {
        Some(tid) => ctx.store().get_title(tid).await.ok().flatten(),
        None => None,
    };
    let (season, episode) = ctx
        .resolve_episode_numbers(mf.title_id.as_deref(), mf.episode_id.as_deref())
        .await;
    let library_roots = ctx
        .import_roots()
        .map(|r| r.library_roots.clone())
        .filter(|r| !r.is_empty())
        .or_else(|| {
            Path::new(&mf.file.path)
                .parent()
                .map(|p| vec![p.to_path_buf()])
        })
        .unwrap_or_default();

    let pipeline = SubtitlePipeline::new(
        (**ctx.store()).clone(),
        SubtitlePipelineConfig {
            library_roots,
            cache_dir: ctx.subtitle_cache_dir().to_path_buf(),
            guard: GuardConfig::default(),
            sync: SyncConfig::default(),
            enable_audio_sync: false,
        },
        (**ctx.subtitle_providers()).clone(),
        ctx.subtitle_translator().cloned(),
    )
    .map_err(|err| err.to_string())?;

    let query = SubtitleQuery {
        title: title
            .as_ref()
            .map(|t| t.name.clone())
            .unwrap_or_else(|| mf.file.path.clone()),
        kind: title
            .as_ref()
            .map(|t| t.kind)
            .unwrap_or(DomainMediaKind::Movie),
        external_ids: title
            .as_ref()
            .map(|t| t.external_ids.clone())
            .unwrap_or_default(),
        season,
        episode,
        file_hash: None,
        file_size_bytes: Some(mf.file.size_bytes),
        languages: missing_initial.clone(),
    };

    let _ = pipeline
        .ensure_subtitles(EnsureSubtitlesRequest {
            media_file_id: mf.file.id.clone(),
            media_path: PathBuf::from(&mf.file.path),
            query,
            wanted_languages: missing_initial,
        })
        .await;

    let updated_subs = ctx
        .store()
        .list_subtitles_for_media_file(&mf.file.id)
        .await
        .unwrap_or_default();
    let still_missing: Vec<String> = required
        .iter()
        .filter(|lang| {
            !updated_subs
                .iter()
                .any(|s| &s.language == *lang && s.verified)
        })
        .cloned()
        .collect();

    if still_missing.is_empty() {
        Ok(AutoSubtitleOutcome::Ready)
    } else {
        Ok(AutoSubtitleOutcome::Missing {
            missing_languages: still_missing,
        })
    }
}

async fn collect_busy_download_targets(ctx: &AppContext) -> Result<BTreeSet<String>, String> {
    let downloads = ctx
        .store()
        .list_downloads_with_targets()
        .await
        .map_err(|err| err.to_string())?;
    let mut busy = BTreeSet::new();
    for dl in downloads {
        if dl.imported || dl.item.state == DomainDownloadState::Failed {
            continue;
        }
        if let Some(eid) = dl.episode_id {
            busy.insert(format!("episode:{eid}"));
        } else if let Some(tid) = dl.title_id {
            busy.insert(format!("title:{tid}"));
        }
    }
    Ok(busy)
}

pub async fn run_aired_episode_check_once(
    ctx: &AppContext,
    today: NaiveDate,
) -> Result<AiredCheckOutcome, String> {
    let titles = ctx
        .store()
        .list_titles()
        .await
        .map_err(|err| err.to_string())?;

    let mut busy_targets = collect_busy_download_targets(ctx).await?;

    let has_indexers = {
        let rt = ctx.indexers_lock().read().await;
        !rt.manager.is_empty()
    };
    let can_attempt_search = !ctx.shadow_mode() && has_indexers && ctx.has_download_backend();

    let mut outcome = AiredCheckOutcome::default();

    for title in titles {
        if !title.monitored
            || !matches!(title.kind, DomainMediaKind::Series | DomainMediaKind::Anime)
        {
            continue;
        }
        let episodes = ctx
            .store()
            .list_episodes_for_title(&title.id)
            .await
            .map_err(|err| err.to_string())?;
        let media_files = ctx
            .store()
            .list_media_files_for_title(&title.id)
            .await
            .map_err(|err| err.to_string())?;
        let backed_episodes: BTreeSet<String> = media_files
            .into_iter()
            .filter_map(|mf| mf.episode_id)
            .collect();

        let title_key = format!("title:{}", title.id);
        for ep in episodes {
            if !ep.monitored || ep.season_number == 0 {
                continue;
            }
            let Some(air_date) = ep.air_date else {
                continue;
            };
            if air_date > today || backed_episodes.contains(&ep.id) {
                continue;
            }

            let target_key = format!("episode:{}", ep.id);
            let mut reservation = if can_attempt_search
                && !busy_targets.contains(&target_key)
                && !busy_targets.contains(&title_key)
            {
                ctx.try_reserve_grab_target(target_key.clone()).await
            } else {
                None
            };
            if reservation.is_some() {
                let current_busy = collect_busy_download_targets(ctx).await?;
                if current_busy.contains(&target_key) || current_busy.contains(&title_key) {
                    busy_targets = current_busy;
                    reservation = None;
                }
            }
            let search_result = if reservation.is_some() {
                Some(
                    ctx.download_releases_with_search_status(DownloadReleasesInput {
                        title_id: title.id.clone(),
                        season: Some(ep.season_number),
                        episode: Some(ep.episode_number),
                        include_rejected: Some(false),
                    })
                    .await,
                )
            } else {
                None
            };
            let search_started = matches!(search_result, Some(Ok((_, true))));

            if !ctx
                .store()
                .has_event("episode.aired", &ep.id)
                .await
                .map_err(|err| err.to_string())?
            {
                let payload = EpisodeAiredPayload {
                    title_id: title.id.clone(),
                    episode_id: ep.id.clone(),
                    season_number: ep.season_number,
                    episode_number: ep.episode_number,
                    search_started,
                };
                let payload_json = serde_json::to_value(&payload).map_err(|err| err.to_string())?;
                if let Some(committed) = ctx
                    .store()
                    .append_event_if_absent("episode.aired", &ep.id, payload_json, None)
                    .await
                    .map_err(|err| err.to_string())?
                {
                    ctx.store_bus().observe_committed_seq(committed.seq);
                    outcome.newly_emitted_episodes.push(ep.id.clone());
                }
            }

            let Some(_reservation) = reservation else {
                continue;
            };

            if let Some(Ok((found, _))) = search_result
                && let Some(best) = found.releases.first()
                && let Ok(grabbed) = ctx
                    .download_grab(DownloadGrabInput {
                        title_id: title.id.clone(),
                        release_guid: best.release_guid.clone(),
                        protocol: None,
                        force: Some(false),
                    })
                    .await
            {
                busy_targets.insert(target_key);
                outcome.grabbed_download_ids.push(grabbed.download_id);
            }
        }
    }

    Ok(outcome)
}

#[derive(Clone, Copy, Debug)]
pub struct SchedulerIntervals {
    pub download_poll: Duration,
    pub rss_or_shadow: Duration,
    pub aired_check: Duration,
    pub retry_sweep: Duration,
}

impl SchedulerIntervals {
    pub fn from_context(ctx: &AppContext) -> Self {
        let daemon = ctx.daemon_config();
        let rss_or_shadow_secs = if ctx.shadow_mode() {
            daemon.shadow_interval_secs
        } else {
            daemon.rss_interval_secs
        };
        Self {
            download_poll: ctx.download_poll_interval(),
            rss_or_shadow: Duration::from_secs(rss_or_shadow_secs.max(1)),
            aired_check: Duration::from_secs(daemon.aired_check_interval_secs.max(1)),
            retry_sweep: Duration::from_secs(30),
        }
    }
}

pub struct DaemonScheduler {
    cancel: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

impl DaemonScheduler {
    pub fn start(ctx: Arc<AppContext>, cancel: CancellationToken) -> Self {
        let intervals = SchedulerIntervals::from_context(&ctx);
        Self::start_with_intervals(ctx, cancel, intervals)
    }

    pub fn start_with_intervals(
        ctx: Arc<AppContext>,
        cancel: CancellationToken,
        intervals: SchedulerIntervals,
    ) -> Self {
        let mut tasks = Vec::new();

        tasks.push(spawn_download_and_auto_import_loop(
            Arc::clone(&ctx),
            cancel.child_token(),
            intervals.download_poll,
            intervals.retry_sweep,
        ));

        tasks.push(spawn_auto_subtitles_loop(
            Arc::clone(&ctx),
            cancel.child_token(),
            intervals.retry_sweep,
        ));

        tasks.push(spawn_periodic_worker(
            cancel.child_token(),
            intervals.rss_or_shadow,
            {
                let ctx = Arc::clone(&ctx);
                move || {
                    let ctx = Arc::clone(&ctx);
                    async move {
                        if ctx.shadow_mode() {
                            match run_shadow_tick_once(&ctx).await {
                                Ok(_) => ctx.clear_runtime_issue("scheduler:shadow"),
                                Err(err) => ctx.record_runtime_issue(HealthIssue {
                                    component: "scheduler:shadow".to_owned(),
                                    severity: HealthSeverity::Warning,
                                    cause: format!("Periodic shadow cycle failed: {err}"),
                                    retry_after: None,
                                }),
                            }
                        } else {
                            match run_rss_sync_once(&ctx).await {
                                Ok(_) => ctx.clear_runtime_issue("scheduler:rss"),
                                Err(err) => ctx.record_runtime_issue(HealthIssue {
                                    component: "scheduler:rss".to_owned(),
                                    severity: HealthSeverity::Warning,
                                    cause: format!("Periodic RSS sync failed: {err}"),
                                    retry_after: None,
                                }),
                            }
                        }
                    }
                }
            },
        ));

        tasks.push(spawn_periodic_worker(
            cancel.child_token(),
            intervals.aired_check,
            {
                let ctx = Arc::clone(&ctx);
                move || {
                    let ctx = Arc::clone(&ctx);
                    async move {
                        match run_aired_episode_check_once(&ctx, Utc::now().date_naive()).await {
                            Ok(_) => ctx.clear_runtime_issue("scheduler:aired_monitor"),
                            Err(err) => ctx.record_runtime_issue(HealthIssue {
                                component: "scheduler:aired_monitor".to_owned(),
                                severity: HealthSeverity::Warning,
                                cause: format!("Aired-episode monitor failed: {err}"),
                                retry_after: None,
                            }),
                        }
                    }
                }
            },
        ));

        Self { cancel, tasks }
    }

    pub async fn shutdown(self) {
        self.cancel.cancel();
        for task in self.tasks {
            let _ = task.await;
        }
    }
}

fn spawn_periodic_worker<F, Fut>(
    cancel: CancellationToken,
    period: Duration,
    mut run_once: F,
) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut machine = PeriodicLoopState::new();
        let mut ticker = tokio::time::interval(period.max(Duration::from_millis(10)));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut in_flight: Option<JoinHandle<()>> = None;

        loop {
            if let Some(handle) = in_flight.as_mut() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        let effects = machine.transition(PeriodicLoopEvent::Shutdown);
                        if effects.contains(&PeriodicLoopEffect::CancelWork) {
                            handle.abort();
                            let _ = handle.await;
                        }
                        break;
                    }
                    _ = &mut *handle => {
                        in_flight = None;
                        let effects = machine.transition(PeriodicLoopEvent::WorkFinished);
                        if effects.contains(&PeriodicLoopEffect::RunWork) {
                            in_flight = Some(tokio::spawn(run_once()));
                        }
                    }
                    _ = ticker.tick() => {
                        let _ = machine.transition(PeriodicLoopEvent::Tick);
                    }
                }
            } else {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        let _ = machine.transition(PeriodicLoopEvent::Shutdown);
                        break;
                    }
                    _ = ticker.tick() => {
                        let effects = machine.transition(PeriodicLoopEvent::Tick);
                        if effects.contains(&PeriodicLoopEffect::RunWork) {
                            in_flight = Some(tokio::spawn(run_once()));
                        }
                    }
                }
            }
        }
    })
}

async fn drive_auto_import_event(
    ctx: &Arc<AppContext>,
    tracker: &Arc<AsyncMutex<AutoImportTracker>>,
    download_id: String,
    event: AutoImportEvent,
) {
    let effects = {
        let mut guard = tracker.lock().await;
        guard.transition(&download_id, event)
    };
    if !effects.contains(&AutoImportEffect::StartImport) {
        return;
    }

    let result = auto_import_download(ctx, &download_id).await;
    let completion_event = match result {
        Ok(AutoImportRunOutcome::Imported | AutoImportRunOutcome::AlreadyImported) => {
            AutoImportEvent::ImportSucceeded
        }
        Ok(AutoImportRunOutcome::Skipped) => AutoImportEvent::ImportSkipped,
        Err(reason) => AutoImportEvent::ImportFailed {
            now: Utc::now(),
            reason,
        },
    };
    let post_effects = {
        let mut guard = tracker.lock().await;
        guard.transition(&download_id, completion_event)
    };
    let component = format!("auto_import:{download_id}");
    for effect in post_effects {
        match effect {
            AutoImportEffect::ClearHealthIssue => ctx.clear_runtime_issue(&component),
            AutoImportEffect::RecordHealthIssue { cause, retry_after } => {
                ctx.record_runtime_issue(HealthIssue {
                    component: component.clone(),
                    severity: HealthSeverity::Warning,
                    cause,
                    retry_after: retry_after
                        .map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                });
            }
            AutoImportEffect::StartImport => {}
        }
    }
}

fn spawn_download_and_auto_import_loop(
    ctx: Arc<AppContext>,
    cancel: CancellationToken,
    poll_interval: Duration,
    retry_interval: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let tracker = Arc::new(AsyncMutex::new(AutoImportTracker::default()));
        let mut events = ctx.bus().subscribe(None, None);
        let mut poll_ticker = tokio::time::interval(poll_interval.max(Duration::from_millis(10)));
        poll_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        poll_ticker.tick().await;
        let mut retry_ticker = tokio::time::interval(retry_interval.max(Duration::from_millis(50)));
        retry_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        retry_ticker.tick().await;

        let mut import_tasks: Vec<JoinHandle<()>> = Vec::new();

        loop {
            import_tasks.retain(|h| !h.is_finished());
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    for handle in import_tasks {
                        handle.abort();
                        let _ = handle.await;
                    }
                    break;
                }
                maybe_record = events.next() => {
                    let Some(Ok(record)) = maybe_record else {
                        break;
                    };
                    if let DomainEvent::DownloadCompleted(payload) = record.envelope.event
                        && ctx.daemon_config().auto_import
                        && !ctx.shadow_mode()
                    {
                        let ctx_c = Arc::clone(&ctx);
                        let tracker_c = Arc::clone(&tracker);
                        let dl_id = payload.download_id;
                        import_tasks.push(tokio::spawn(async move {
                            drive_auto_import_event(
                                &ctx_c,
                                &tracker_c,
                                dl_id,
                                AutoImportEvent::DownloadCompleted { now: Utc::now() },
                            )
                            .await;
                        }));
                    }
                }
                _ = poll_ticker.tick() => {
                    ctx.poll_downloads_once().await;
                    if ctx.daemon_config().auto_import && !ctx.shadow_mode()
                        && let Ok(downloads) = ctx.store().list_downloads_with_targets().await
                    {
                        for dl in downloads {
                            if !dl.imported && dl.item.state == DomainDownloadState::Completed {
                                let ctx_c = Arc::clone(&ctx);
                                let tracker_c = Arc::clone(&tracker);
                                let dl_id = dl.item.id;
                                import_tasks.push(tokio::spawn(async move {
                                    drive_auto_import_event(
                                        &ctx_c,
                                        &tracker_c,
                                        dl_id,
                                        AutoImportEvent::DownloadCompleted { now: Utc::now() },
                                    )
                                    .await;
                                }));
                            }
                        }
                    }
                }
                _ = retry_ticker.tick() => {
                    if ctx.daemon_config().auto_import && !ctx.shadow_mode() {
                        let due = tracker.lock().await.due_retries(Utc::now());
                        for dl_id in due {
                            let ctx_c = Arc::clone(&ctx);
                            let tracker_c = Arc::clone(&tracker);
                            import_tasks.push(tokio::spawn(async move {
                                drive_auto_import_event(
                                    &ctx_c,
                                    &tracker_c,
                                    dl_id,
                                    AutoImportEvent::RetryDue { now: Utc::now() },
                                )
                                .await;
                            }));
                        }
                    }
                }
            }
        }
    })
}

async fn drive_auto_subtitle_event(
    ctx: &Arc<AppContext>,
    tracker: &Arc<AsyncMutex<AutoSubtitleTracker>>,
    media_file_id: String,
    event: AutoSubtitleEvent,
) {
    let effects = {
        let mut guard = tracker.lock().await;
        guard.transition(&media_file_id, event)
    };
    if !effects.contains(&AutoSubtitleEffect::RunSubtitles) {
        return;
    }

    let completion = match auto_subtitles_for_media_file(ctx, &media_file_id).await {
        Ok(AutoSubtitleOutcome::Ready) => AutoSubtitleEvent::CompletedReady,
        Ok(AutoSubtitleOutcome::Missing { missing_languages }) => {
            AutoSubtitleEvent::CompletedMissing {
                now: Utc::now(),
                missing_languages,
            }
        }
        Err(_) => AutoSubtitleEvent::CompletedMissing {
            now: Utc::now(),
            missing_languages: vec!["unknown".to_owned()],
        },
    };
    let post_effects = {
        let mut guard = tracker.lock().await;
        guard.transition(&media_file_id, completion)
    };
    let component = format!("subtitle.missing:{media_file_id}");
    for effect in post_effects {
        match effect {
            AutoSubtitleEffect::ClearMissingIssue => ctx.clear_runtime_issue(&component),
            AutoSubtitleEffect::RecordMissingIssue {
                missing_languages,
                retry_after,
            } => {
                ctx.record_runtime_issue(HealthIssue {
                    component: component.clone(),
                    severity: HealthSeverity::Warning,
                    cause: format!(
                        "Missing required verified subtitles ({}) for media file '{media_file_id}'",
                        missing_languages.join(", ")
                    ),
                    retry_after: retry_after
                        .map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                });
            }
            AutoSubtitleEffect::RunSubtitles => {}
        }
    }
}

async fn reconcile_pending_subtitles(
    ctx: &Arc<AppContext>,
    tracker: &Arc<AsyncMutex<AutoSubtitleTracker>>,
    sub_tasks: &mut Vec<JoinHandle<()>>,
) {
    if !ctx.daemon_config().auto_subtitles || ctx.shadow_mode() {
        return;
    }
    let Ok(media_files) = ctx.store().list_all_media_files().await else {
        return;
    };
    for mf in media_files {
        if mf.ready_emitted {
            continue;
        }
        let required = if !mf.required_subtitle_languages.is_empty() {
            mf.required_subtitle_languages
        } else if let Some(tid) = mf.title_id.as_deref() {
            ctx.required_languages_for_title(tid).await
        } else {
            Vec::new()
        };
        if required.is_empty() {
            continue;
        }
        let ctx_c = Arc::clone(ctx);
        let tracker_c = Arc::clone(tracker);
        let mf_id = mf.file.id;
        sub_tasks.push(tokio::spawn(async move {
            drive_auto_subtitle_event(
                &ctx_c,
                &tracker_c,
                mf_id,
                AutoSubtitleEvent::MediaImported { now: Utc::now() },
            )
            .await;
        }));
    }
}

fn spawn_auto_subtitles_loop(
    ctx: Arc<AppContext>,
    cancel: CancellationToken,
    retry_interval: Duration,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let tracker = Arc::new(AsyncMutex::new(AutoSubtitleTracker::default()));
        let mut events = ctx.bus().subscribe(None, None);
        let mut retry_ticker = tokio::time::interval(retry_interval.max(Duration::from_millis(50)));
        retry_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        retry_ticker.tick().await;
        let mut sub_tasks: Vec<JoinHandle<()>> = Vec::new();

        reconcile_pending_subtitles(&ctx, &tracker, &mut sub_tasks).await;

        loop {
            sub_tasks.retain(|h| !h.is_finished());
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    for handle in sub_tasks {
                        handle.abort();
                        let _ = handle.await;
                    }
                    break;
                }
                maybe_record = events.next() => {
                    let Some(Ok(record)) = maybe_record else {
                        break;
                    };
                    if record.truncated {
                        reconcile_pending_subtitles(&ctx, &tracker, &mut sub_tasks).await;
                    }
                    if let DomainEvent::LibraryImported(payload) = record.envelope.event
                        && ctx.daemon_config().auto_subtitles
                        && !ctx.shadow_mode()
                    {
                        let ctx_c = Arc::clone(&ctx);
                        let tracker_c = Arc::clone(&tracker);
                        let mf_id = payload.media_file_id;
                        sub_tasks.push(tokio::spawn(async move {
                            drive_auto_subtitle_event(
                                &ctx_c,
                                &tracker_c,
                                mf_id,
                                AutoSubtitleEvent::MediaImported { now: Utc::now() },
                            )
                            .await;
                        }));
                    }
                }
                _ = retry_ticker.tick() => {
                    if ctx.daemon_config().auto_subtitles && !ctx.shadow_mode() {
                        let due = tracker.lock().await.due_retries(Utc::now());
                        for mf_id in due {
                            let ctx_c = Arc::clone(&ctx);
                            let tracker_c = Arc::clone(&tracker);
                            sub_tasks.push(tokio::spawn(async move {
                                drive_auto_subtitle_event(
                                    &ctx_c,
                                    &tracker_c,
                                    mf_id,
                                    AutoSubtitleEvent::RetryDue { now: Utc::now() },
                                )
                                .await;
                            }));
                        }
                    }
                }
            }
        }
    })
}
