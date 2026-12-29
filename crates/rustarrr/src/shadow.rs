use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rustarrr_domain::{
    Episode, IndexerRelease, MediaKind, ParsedRelease, PolicyDecision, QualitySource, ReleaseType,
    Resolution, RuleScore, Season, Title,
};
use rustarrr_download::{DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, inspect_torrent_bytes};
use rustarrr_indexers::{IndexerManager, IndexerOutcome};
use rustarrr_meta::evaluate_aired_guard;
use rustarrr_parse::parse_release;
use rustarrr_policy::{AppDialect, QualityProfile, QualityProfileItem, ReleaseEvaluationInput};
use rustarrr_store::{
    HistoryEntryRecord, MediaFileRecord, MediaTarget, ProfileRecord,
    ReleaseEvaluationInput as StoreReleaseEvaluationInput, ShadowDivergenceRecord, ShadowRunRecord,
    Store, StoreError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;
use url::Url;

use crate::engines::{
    DerivedExistingRelease, EffectiveQualityProfile,
    build_scoring_engine as build_app_scoring_engine, build_title_metadata,
    build_unified_scoring_engine, compute_wanted_seasons, derive_existing_release,
    derive_existing_release_filename_only, payload_expectation_for_release,
    profile_record_to_effective_profile, recorded_release_title_for_media_file,
    select_existing_media_file_for_release,
};
use crate::importer::{
    AppEndpointConfig, ImportError, fetch_recent_servarr_history, fnv1a_64_hex, redact_inline_urls,
};

#[derive(Debug, Error)]
pub enum ShadowError {
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("legacy history fetch error: {0}")]
    HistoryFetch(#[from] ImportError),
    #[error("policy evaluation error: {0}")]
    Policy(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowAppScope {
    Radarr,
    Sonarr,
    #[default]
    All,
}

impl ShadowAppScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Radarr => "radarr",
            Self::Sonarr => "sonarr",
            Self::All => "all",
        }
    }

    fn allows_kind(self, kind: MediaKind) -> bool {
        match self {
            Self::Radarr => kind == MediaKind::Movie,
            Self::Sonarr => matches!(kind, MediaKind::Series | MediaKind::Anime),
            Self::All => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LegacyAction {
    Grabbed,
    NotGrabbed,
    Rejected,
}

impl LegacyAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grabbed => "grabbed",
            Self::NotGrabbed => "not_grabbed",
            Self::Rejected => "rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DivergenceKind {
    Match,
    IntentionalImprovement,
    AiredGuardRejected,
    LegacyGrabbedRustarrrRejected,
    RustarrrAcceptedLegacyNotGrabbed,
    ScoreMismatch,
    AmbiguousLegacyMatch,
}

impl DivergenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::IntentionalImprovement => "intentional_improvement",
            Self::AiredGuardRejected => "aired_guard_rejected",
            Self::LegacyGrabbedRustarrrRejected => "legacy_grabbed_rustarrr_rejected",
            Self::RustarrrAcceptedLegacyNotGrabbed => "rustarrr_accepted_legacy_not_grabbed",
            Self::ScoreMismatch => "score_mismatch",
            Self::AmbiguousLegacyMatch => "ambiguous_legacy_match",
        }
    }

    pub fn is_intentional_improvement(self) -> bool {
        matches!(
            self,
            Self::IntentionalImprovement | Self::AiredGuardRejected
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImprovementReason {
    HonestAnimeSource,
    MultiSeasonPack,
    MediaprobeGroundTruth,
    CleanRegoRejection,
    PayloadRejected,
    AiredGuardRejected,
}

impl ImprovementReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HonestAnimeSource => "honest_anime_source",
            Self::MultiSeasonPack => "multi_season_pack",
            Self::MediaprobeGroundTruth => "mediaprobe_ground_truth",
            Self::CleanRegoRejection => "clean_rego_rejection",
            Self::PayloadRejected => "payload_rejected",
            Self::AiredGuardRejected => "aired_guard_rejected",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyDecision {
    pub app: String,
    pub release_title: String,
    pub action: LegacyAction,
    pub title_id: Option<String>,
    pub episode_id: Option<String>,
    pub custom_format_score: Option<i32>,
    pub occurred_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub indexer_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ShadowCycleConfig {
    pub run_id: Option<String>,
    pub app: ShadowAppScope,
    pub radarr_history_source: Option<AppEndpointConfig>,
    pub sonarr_history_source: Option<AppEndpointConfig>,
    pub history_limit: u32,
    pub use_stored_history: bool,
    pub feed_releases: Vec<IndexerRelease>,
    pub legacy_decisions: Vec<LegacyDecision>,
    pub candidate_torrent_bytes: BTreeMap<String, Vec<u8>>,
    pub now: Option<DateTime<Utc>>,
    pub timeout_secs: u64,
}

impl Default for ShadowCycleConfig {
    fn default() -> Self {
        Self {
            run_id: None,
            app: ShadowAppScope::All,
            radarr_history_source: None,
            sonarr_history_source: None,
            history_limit: 100,
            use_stored_history: true,
            feed_releases: Vec::new(),
            legacy_decisions: Vec::new(),
            candidate_torrent_bytes: BTreeMap::new(),
            now: None,
            timeout_secs: 30,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSource {
    Feed,
    HistoryReplay,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowEvaluationItem {
    pub app: String,
    pub source: CandidateSource,
    pub release_id: Option<String>,
    pub release_title: String,
    pub target_kind: String,
    pub target_id: Option<String>,
    pub rustarrr_accepted: bool,
    pub legacy_action: LegacyAction,
    pub divergence_kind: DivergenceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub improvement_reason: Option<ImprovementReason>,
    pub score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowCycleResult {
    pub run: ShadowRunRecord,
    pub evaluations: Vec<ShadowEvaluationItem>,
    pub divergences: Vec<ShadowDivergenceRecord>,
    pub by_kind: BTreeMap<String, u64>,
    pub by_improvement_reason: BTreeMap<String, u64>,
    pub total_intentional_improvements: u64,
    pub total_regressions: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowDiffReport {
    pub total_runs: u64,
    pub total_evaluated: u64,
    pub total_matches: u64,
    pub total_divergences: u64,
    pub total_intentional_improvements: u64,
    pub total_regressions: u64,
    pub total_feed_evaluated: u64,
    pub total_history_replay_evaluated: u64,
    pub total_feed_indexers_ok: u64,
    pub total_feed_indexers_failed: u64,
    pub feed_errors: Vec<String>,
    pub by_kind: BTreeMap<String, u64>,
    pub by_improvement_reason: BTreeMap<String, u64>,
    pub runs: Vec<ShadowRunRecord>,
    pub divergences: Vec<ShadowDivergenceRecord>,
}

struct EvaluationCandidate {
    source: CandidateSource,
    release: IndexerRelease,
    legacy: Option<LegacyDecision>,
    ambiguous_match: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct PerAppStats {
    evaluated: u64,
    matches: u64,
    divergences: u64,
    #[serde(default)]
    intentional_improvements: u64,
    #[serde(default)]
    regressions: u64,
    feed_evaluated: u64,
    history_replay_evaluated: u64,
}

pub async fn run_shadow_cycle(
    store: &Store,
    indexer_manager: Option<&IndexerManager>,
    config: &ShadowCycleConfig,
) -> Result<ShadowCycleResult, ShadowError> {
    let started_at = config.now.unwrap_or_else(Utc::now);
    let timeout = Duration::from_secs(config.timeout_secs.max(1));
    let run_id = config.run_id.clone().unwrap_or_else(|| {
        format!(
            "shadow-{}-{}",
            config.app.as_str(),
            started_at.timestamp_millis()
        )
    });

    let mut feed_releases = config.feed_releases.clone();
    let mut feed_indexers_ok = 0u64;
    let mut feed_indexers_failed = 0u64;
    let mut feed_errors = Vec::new();

    if let Some(manager) = indexer_manager {
        let report = manager.sync_feed().await;
        for outcome in &report.outcomes {
            match outcome {
                IndexerOutcome::Succeeded { .. } => {
                    feed_indexers_ok += 1;
                }
                IndexerOutcome::Failed {
                    indexer_id, cause, ..
                }
                | IndexerOutcome::BackedOff {
                    indexer_id, cause, ..
                } => {
                    feed_indexers_failed += 1;
                    feed_errors.push(format!("{indexer_id}: {}", redact_inline_urls(cause)));
                }
            }
        }
        feed_releases.extend(report.releases);
    }

    let mut legacy_decisions = config.legacy_decisions.clone();
    let has_live_history_source =
        config.radarr_history_source.is_some() || config.sonarr_history_source.is_some();

    if let Some(radarr) = &config.radarr_history_source
        && matches!(config.app, ShadowAppScope::Radarr | ShadowAppScope::All)
    {
        let entries =
            fetch_recent_servarr_history("radarr", radarr, config.history_limit, timeout).await?;
        legacy_decisions.extend(history_to_legacy_decisions(&entries));
    }

    if let Some(sonarr) = &config.sonarr_history_source
        && matches!(config.app, ShadowAppScope::Sonarr | ShadowAppScope::All)
    {
        let entries =
            fetch_recent_servarr_history("sonarr", sonarr, config.history_limit, timeout).await?;
        legacy_decisions.extend(history_to_legacy_decisions(&entries));
    }

    if config.use_stored_history && !has_live_history_source && legacy_decisions.is_empty() {
        let app_filter = match config.app {
            ShadowAppScope::Radarr => Some("radarr"),
            ShadowAppScope::Sonarr => Some("sonarr"),
            ShadowAppScope::All => None,
        };
        let entries = store
            .list_history_entries(app_filter, Some(config.history_limit as usize))
            .await?;
        legacy_decisions.extend(history_to_legacy_decisions(&entries));
    }

    let titles = store.list_titles().await?;
    let original_languages = store.list_title_original_languages().await?;
    let profiles = store.list_profiles().await?;
    let rule_packs = store.list_rule_packs().await?;

    let mut seasons_by_title: HashMap<String, Vec<Season>> = HashMap::new();
    let mut episodes_by_title: HashMap<String, Vec<Episode>> = HashMap::new();
    let mut media_files_by_title: HashMap<String, Vec<MediaFileRecord>> = HashMap::new();
    let mut history_by_title: HashMap<String, Vec<HistoryEntryRecord>> = HashMap::new();
    for title in &titles {
        if matches!(title.kind, MediaKind::Series | MediaKind::Anime) {
            let seasons = store.list_seasons_for_title(&title.id).await?;
            seasons_by_title.insert(title.id.clone(), seasons);
            let eps = store.list_episodes_for_title(&title.id).await?;
            episodes_by_title.insert(title.id.clone(), eps);
        }
        let files = store.list_media_files_for_title(&title.id).await?;
        if !files.is_empty() {
            media_files_by_title.insert(title.id.clone(), files);
            let title_history = store.list_provenance_history_for_title(&title.id).await?;
            if !title_history.is_empty() {
                history_by_title.insert(title.id.clone(), title_history);
            }
        }
    }

    let mut invalid_payload_by_guid: HashMap<String, String> = HashMap::new();
    let mut invalid_payload_by_hash: HashMap<String, String> = HashMap::new();
    let mut invalid_payload_title_only: HashMap<String, String> = HashMap::new();
    for checkpoint in store.list_download_checkpoints().await? {
        let Some(cause) = checkpoint.failure_cause.as_ref() else {
            continue;
        };
        if cause.get("_tag").and_then(Value::as_str) != Some("invalid_payload") {
            continue;
        }
        let reason = cause
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("invalid torrent payload")
            .to_owned();
        let req = checkpoint
            .request
            .as_ref()
            .and_then(|envelope| envelope.get("request").or(Some(envelope)));
        let cp_guid = req
            .and_then(|r| r.get("release_guid"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cp_hash = req
            .and_then(|r| r.get("info_hash"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        if let Some(guid) = cp_guid {
            invalid_payload_by_guid.insert(guid.to_owned(), reason.clone());
        }
        if let Some(ref hash) = cp_hash {
            invalid_payload_by_hash.insert(hash.clone(), reason.clone());
        }
        if cp_guid.is_none() && cp_hash.is_none() {
            let key = normalize_release_key(&checkpoint.item.name);
            if !key.is_empty() {
                invalid_payload_title_only.insert(key, reason);
            }
        }
    }

    let titles_by_id: HashMap<&str, &Title> = titles.iter().map(|t| (t.id.as_str(), t)).collect();
    let profiles_by_id: HashMap<&str, &ProfileRecord> =
        profiles.iter().map(|p| (p.id.as_str(), p)).collect();

    let has_legacy_imported = rule_packs.iter().any(|p| {
        p.enabled && (p.id.starts_with("imported_radarr_") || p.id.starts_with("imported_sonarr_"))
    });
    let has_native_packs = rule_packs.iter().any(|p| {
        p.enabled && !p.id.starts_with("imported_radarr_") && !p.id.starts_with("imported_sonarr_")
    });
    let unified_engine = build_unified_scoring_engine(&rule_packs).map_err(ShadowError::Policy)?;
    let radarr_engine =
        build_app_scoring_engine(AppDialect::Radarr, &rule_packs).map_err(ShadowError::Policy)?;
    let sonarr_engine =
        build_app_scoring_engine(AppDialect::Sonarr, &rule_packs).map_err(ShadowError::Policy)?;

    let mut unique_feed_releases = Vec::new();
    let mut seen_feed_keys = HashSet::new();
    for release in feed_releases {
        let dedup_key = (
            release.indexer_id.clone(),
            release.guid.clone(),
            release.size_bytes,
            normalize_release_key(&release.title),
        );
        if seen_feed_keys.insert(dedup_key) {
            unique_feed_releases.push(release);
        }
    }

    let mut feed_indices_by_title: HashMap<String, Vec<usize>> = HashMap::new();
    for (f_idx, rel) in unique_feed_releases.iter().enumerate() {
        feed_indices_by_title
            .entry(normalize_release_key(&rel.title))
            .or_default()
            .push(f_idx);
    }

    let mut feed_pairings: Vec<Vec<usize>> = vec![Vec::new(); unique_feed_releases.len()];
    let mut consumed_legacy = HashSet::new();
    let mut ambiguous_candidate_indices = HashSet::new();
    let mut ambiguous_legacy = Vec::new();

    for (leg_idx, dec) in legacy_decisions.iter().enumerate() {
        let title_key = normalize_release_key(&dec.release_title);
        let Some(feed_indices) = feed_indices_by_title.get(&title_key) else {
            continue;
        };
        let scored: Vec<(usize, u8)> = feed_indices
            .iter()
            .copied()
            .filter_map(|f_idx| {
                correlation_tier(dec, &unique_feed_releases[f_idx]).map(|tier| (f_idx, tier))
            })
            .collect();
        let Some(best_tier) = scored.iter().map(|&(_, tier)| tier).max() else {
            continue;
        };
        let winners: Vec<usize> = scored
            .into_iter()
            .filter(|&(_, tier)| tier == best_tier)
            .map(|(f_idx, _)| f_idx)
            .collect();
        if winners.len() == 1 {
            feed_pairings[winners[0]].push(leg_idx);
            consumed_legacy.insert(leg_idx);
        } else if winners.len() > 1 {
            consumed_legacy.insert(leg_idx);
            if dec.action == LegacyAction::Grabbed {
                ambiguous_candidate_indices.extend(winners);
                ambiguous_legacy.push(leg_idx);
            }
        }
    }

    let mut candidates: Vec<EvaluationCandidate> = Vec::new();
    for (f_idx, release) in unique_feed_releases.into_iter().enumerate() {
        let paired_indices = &feed_pairings[f_idx];
        if paired_indices.is_empty() {
            if ambiguous_candidate_indices.contains(&f_idx) {
                continue;
            }
            candidates.push(EvaluationCandidate {
                source: CandidateSource::Feed,
                release,
                legacy: None,
                ambiguous_match: false,
            });
        } else {
            let mut distinct_targets = HashSet::new();
            for &leg_idx in paired_indices {
                let dec = &legacy_decisions[leg_idx];
                let target_sig = (
                    dec.app.clone(),
                    dec.title_id.clone(),
                    dec.episode_id.clone(),
                    dec.event_id.clone(),
                );
                if distinct_targets.insert(target_sig) {
                    candidates.push(EvaluationCandidate {
                        source: CandidateSource::Feed,
                        release: release.clone(),
                        legacy: Some(dec.clone()),
                        ambiguous_match: false,
                    });
                }
            }
        }
    }

    let mut seen_replay_keys = HashSet::new();
    for leg_idx in ambiguous_legacy {
        let dec = &legacy_decisions[leg_idx];
        let guid_seed = format!(
            "ambiguous|{}|{:?}|{:?}|{:?}|{}",
            dec.app, dec.title_id, dec.episode_id, dec.event_id, dec.release_title
        );
        candidates.push(EvaluationCandidate {
            source: CandidateSource::HistoryReplay,
            release: IndexerRelease {
                guid: format!("legacy-ambiguous:{}:{}", dec.app, fnv1a_64_hex(&guid_seed)),
                indexer_id: dec
                    .indexer_id
                    .clone()
                    .unwrap_or_else(|| format!("legacy-{}", dec.app)),
                title: dec.release_title.clone(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: dec.size_bytes,
                seeders: None,
                leechers: None,
                published_at: dec.occurred_at,
                categories: Vec::new(),
            },
            legacy: Some(dec.clone()),
            ambiguous_match: true,
        });
    }

    for (leg_idx, dec) in legacy_decisions.iter().enumerate() {
        if dec.action != LegacyAction::Grabbed || consumed_legacy.contains(&leg_idx) {
            continue;
        }
        let replay_key = (
            dec.app.clone(),
            dec.title_id.clone(),
            dec.episode_id.clone(),
            dec.event_id.clone(),
            dec.size_bytes,
            dec.indexer_id.clone(),
            normalize_release_key(&dec.release_title),
        );
        if !seen_replay_keys.insert(replay_key) {
            continue;
        }
        let guid_seed = format!(
            "{}|{:?}|{:?}|{:?}|{}",
            dec.app, dec.title_id, dec.episode_id, dec.event_id, dec.release_title
        );
        candidates.push(EvaluationCandidate {
            source: CandidateSource::HistoryReplay,
            release: IndexerRelease {
                guid: format!("legacy:{}:{}", dec.app, fnv1a_64_hex(&guid_seed)),
                indexer_id: dec
                    .indexer_id
                    .clone()
                    .unwrap_or_else(|| format!("legacy-{}", dec.app)),
                title: dec.release_title.clone(),
                download_url: None,
                magnet_uri: None,
                info_hash: None,
                size_bytes: dec.size_bytes,
                seeders: None,
                leechers: None,
                published_at: dec.occurred_at,
                categories: Vec::new(),
            },
            legacy: Some(dec.clone()),
            ambiguous_match: false,
        });
    }

    let mut evaluations = Vec::new();
    let mut pending_release_evals: Vec<StoreReleaseEvaluationInput> =
        Vec::with_capacity(candidates.len());
    let mut pending_divergences = Vec::new();
    let mut matches_count = 0u64;
    let mut divergences_count = 0u64;
    let mut intentional_improvements_count = 0u64;
    let mut regressions_count = 0u64;
    let mut feed_candidates_evaluated = 0u64;
    let mut history_replay_candidates_evaluated = 0u64;
    let mut by_kind: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_improvement_reason: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_app: BTreeMap<String, PerAppStats> = BTreeMap::new();
    let mut derived_existing_cache: HashMap<(String, String), DerivedExistingRelease> =
        HashMap::new();
    let mut derived_filename_cache: HashMap<(String, String), DerivedExistingRelease> =
        HashMap::new();

    for (idx, candidate) in candidates.iter().enumerate() {
        let release = &candidate.release;
        let legacy = candidate.legacy.as_ref();

        let matched_title = legacy
            .and_then(|d| d.title_id.as_deref())
            .and_then(|id| titles_by_id.get(id).copied())
            .or_else(|| match_release_to_title(&release.title, &titles));

        let Some(title) = matched_title else {
            continue;
        };
        if !config.app.allows_kind(title.kind) {
            continue;
        }

        let dialect = match title.kind {
            MediaKind::Movie => AppDialect::Radarr,
            MediaKind::Series | MediaKind::Anime => AppDialect::Sonarr,
        };
        let app_name = dialect.as_str().to_owned();
        let parsed = parse_release(&release.title, title.kind);

        let title_seasons = seasons_by_title
            .get(&title.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title_episodes = episodes_by_title
            .get(&title.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let title_media_files = media_files_by_title
            .get(&title.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let matched_episode = if matches!(title.kind, MediaKind::Series | MediaKind::Anime) {
            legacy
                .and_then(|d| d.episode_id.as_deref())
                .and_then(|eid| title_episodes.iter().find(|e| e.id == eid))
                .or_else(|| match_parsed_episode(&parsed, title_episodes))
        } else {
            None
        };

        let target = match matched_episode {
            Some(ep) => MediaTarget::Episode { id: ep.id.clone() },
            None => MediaTarget::Title {
                id: title.id.clone(),
            },
        };
        let (target_kind, target_id) = match &target {
            MediaTarget::Title { id } => ("title".to_owned(), Some(id.clone())),
            MediaTarget::Episode { id } => ("episode".to_owned(), Some(id.clone())),
        };

        let aired_guard_rejections: Vec<String> =
            if matches!(title.kind, MediaKind::Series | MediaKind::Anime) {
                let meta = build_title_metadata(title, title_episodes, started_at.date_naive());
                let guard = evaluate_aired_guard(&parsed, &meta, None, started_at);
                if guard.allowed {
                    Vec::new()
                } else {
                    guard
                        .rejections
                        .into_iter()
                        .map(|r| format!("aired_guard: {r}"))
                        .collect()
                }
            } else {
                Vec::new()
            };

        let (profile_key, effective_profile) =
            resolve_effective_profile(title, &profiles_by_id, &profiles);
        let engine = if !has_legacy_imported || (effective_profile.is_native() && has_native_packs)
        {
            &unified_engine
        } else {
            match dialect {
                AppDialect::Radarr => &radarr_engine,
                AppDialect::Sonarr => &sonarr_engine,
            }
        };

        let wanted_seasons = if matches!(title.kind, MediaKind::Series | MediaKind::Anime) {
            compute_wanted_seasons(title_seasons, title_episodes, title_media_files, None)
        } else {
            Vec::new()
        };

        let existing_mf = select_existing_media_file_for_release(
            title.kind,
            &parsed,
            &target,
            title_episodes,
            title_media_files,
        )
        .filter(|mf| {
            candidate.source == CandidateSource::Feed
                || legacy
                    .and_then(|d| d.occurred_at)
                    .is_none_or(|t| mf.file.imported_at < t)
        });

        let title_history = history_by_title
            .get(&title.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let orig_lang = original_languages.get(&title.id).map(String::as_str);
        let derived_existing = existing_mf.and_then(|mf| {
            let cache_key = (mf.file.id.clone(), profile_key.clone());
            if let Some(cached) = derived_existing_cache.get(&cache_key) {
                return Some(cached.clone());
            }
            let recorded_title = recorded_release_title_for_media_file(mf, title_history);
            let derived = derive_existing_release(
                engine,
                &effective_profile,
                title.kind,
                &mf.file,
                orig_lang,
                recorded_title,
            )
            .ok()?;
            derived_existing_cache.insert(cache_key, derived.clone());
            Some(derived)
        });

        let mut eval_input = ReleaseEvaluationInput::new(dialect, parsed.clone());
        eval_input.size_bytes = release.size_bytes;
        eval_input.original_language = original_languages.get(&title.id).cloned();
        eval_input.assume_original_language_if_unknown = true;
        eval_input.wanted_seasons = wanted_seasons;
        if let Some(ref ex) = derived_existing {
            eval_input.existing = Some(ex.existing.clone());
            eval_input.existing_release_group = ex.release_group.clone();
        }

        let policy_decision = effective_profile
            .evaluate(engine, &eval_input)
            .map_err(ShadowError::Policy)?;

        let mediaprobe_changed_decision = if let (Some(mf), Some(ex)) =
            (existing_mf, derived_existing.as_ref())
            && ex.used_mediaprobe
        {
            let cache_key = (mf.file.id.clone(), profile_key.clone());
            let filename_only = if let Some(cached) = derived_filename_cache.get(&cache_key) {
                Some(cached.clone())
            } else {
                let recorded_title = recorded_release_title_for_media_file(mf, title_history);
                derive_existing_release_filename_only(
                    engine,
                    &effective_profile,
                    title.kind,
                    &mf.file,
                    orig_lang,
                    recorded_title,
                )
                .ok()
                .inspect(|d| {
                    derived_filename_cache.insert(cache_key, d.clone());
                })
            };
            if let Some(fn_ex) = filename_only {
                let mut fn_input = eval_input.clone();
                fn_input.existing = Some(fn_ex.existing);
                fn_input.existing_release_group = fn_ex.release_group;
                effective_profile
                    .evaluate(engine, &fn_input)
                    .ok()
                    .is_some_and(|fn_dec| fn_dec.accepted != policy_decision.accepted)
            } else {
                false
            }
        } else {
            false
        };

        let mut payload_rejections: Vec<String> = Vec::new();
        let candidate_torrent = config
            .candidate_torrent_bytes
            .get(&release.guid)
            .or_else(|| {
                release
                    .info_hash
                    .as_deref()
                    .and_then(|h| config.candidate_torrent_bytes.get(h))
            });
        if let Some(torrent_bytes) = candidate_torrent {
            let expectation = payload_expectation_for_release(
                title.kind,
                &parsed,
                title_episodes,
                &target,
                started_at,
            );
            if let Err(rej) = inspect_torrent_bytes(
                torrent_bytes,
                expectation,
                DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
            ) {
                payload_rejections.push(format!("payload_rejected: {rej}"));
            }
        } else if let Some(reason) = invalid_payload_by_guid
            .get(&release.guid)
            .or_else(|| {
                release
                    .info_hash
                    .as_deref()
                    .and_then(|h| invalid_payload_by_hash.get(&h.to_ascii_lowercase()))
            })
            .or_else(|| invalid_payload_title_only.get(&normalize_release_key(&release.title)))
        {
            payload_rejections.push(format!("payload_rejected: {reason}"));
        }

        let mut combined_rejections = policy_decision.rejections.clone();
        combined_rejections.extend(aired_guard_rejections.iter().cloned());
        combined_rejections.extend(payload_rejections.iter().cloned());
        if candidate.ambiguous_match {
            combined_rejections.push(
                "ambiguous_legacy_match: multiple feed candidates share release title without disambiguating indexer/size"
                    .to_owned(),
            );
        }
        let final_accepted = policy_decision.accepted
            && aired_guard_rejections.is_empty()
            && payload_rejections.is_empty();
        let final_decision = PolicyDecision {
            accepted: final_accepted,
            total_score: policy_decision.total_score,
            matched_rules: policy_decision.matched_rules.clone(),
            rejections: combined_rejections,
        };

        let sanitized_release = sanitize_release_for_storage(release);
        let rel_hash_input = format!(
            "{}|{}|{:?}|{}",
            sanitized_release.indexer_id,
            sanitized_release.guid,
            sanitized_release.size_bytes,
            sanitized_release.title
        );
        let release_id = format!(
            "shadow_rel:{}:{}",
            sanitized_release.indexer_id,
            fnv1a_64_hex(&rel_hash_input)
        );
        pending_release_evals.push(StoreReleaseEvaluationInput {
            release_id: release_id.clone(),
            release: sanitized_release,
            parsed: Some(parsed.clone()),
            target: target.clone(),
            decision: final_decision.clone(),
        });

        let legacy_action = legacy.map_or(LegacyAction::NotGrabbed, |d| d.action);
        let legacy_cf_score = legacy.and_then(|d| d.custom_format_score);

        let (divergence_kind, improvement_reason) = if candidate.ambiguous_match {
            (DivergenceKind::AmbiguousLegacyMatch, None)
        } else {
            classify_divergence(&DivergenceObservation {
                parsed: &parsed,
                kind: title.kind,
                final_accepted,
                policy_accepted: policy_decision.accepted,
                aired_guard_rejected: !aired_guard_rejections.is_empty(),
                aired_guard_episode_already_aired: matched_episode
                    .is_some_and(|ep| ep.air_date.is_some_and(|d| d <= started_at.date_naive())),
                payload_rejected: !payload_rejections.is_empty(),
                mediaprobe_changed_decision,
                policy_rejections: &policy_decision.rejections,
                score: final_decision.total_score,
                legacy_action,
                legacy_cf_score,
            })
        };

        let app_stats = by_app.entry(app_name.clone()).or_default();
        app_stats.evaluated += 1;
        match candidate.source {
            CandidateSource::Feed => {
                feed_candidates_evaluated += 1;
                app_stats.feed_evaluated += 1;
            }
            CandidateSource::HistoryReplay => {
                history_replay_candidates_evaluated += 1;
                app_stats.history_replay_evaluated += 1;
            }
        }

        *by_kind
            .entry(divergence_kind.as_str().to_owned())
            .or_insert(0) += 1;
        if let Some(reason) = improvement_reason {
            *by_improvement_reason
                .entry(reason.as_str().to_owned())
                .or_insert(0) += 1;
        }

        if divergence_kind == DivergenceKind::Match {
            matches_count += 1;
            app_stats.matches += 1;
        } else {
            divergences_count += 1;
            app_stats.divergences += 1;
            if divergence_kind.is_intentional_improvement() {
                intentional_improvements_count += 1;
                app_stats.intentional_improvements += 1;
            } else {
                regressions_count += 1;
                app_stats.regressions += 1;
            }
            let div_seed = format!(
                "{idx}|{release_id}|{target_kind}|{:?}|{:?}|{}",
                target_id,
                legacy.and_then(|d| d.event_id.as_deref()),
                release.title
            );
            let div_id = format!("{run_id}:div:{idx}:{}", fnv1a_64_hex(&div_seed));
            pending_divergences.push(ShadowDivergenceRecord {
                id: div_id,
                run_id: run_id.clone(),
                app: app_name.clone(),
                target_kind: target_kind.clone(),
                target_id: target_id.clone(),
                release_id: Some(release_id.clone()),
                release_title: release.title.clone(),
                rustarrr_decision: if final_accepted {
                    "accepted".to_owned()
                } else {
                    "rejected".to_owned()
                },
                legacy_action: legacy_action.as_str().to_owned(),
                divergence_kind: divergence_kind.as_str().to_owned(),
                improvement_reason: improvement_reason.map(|r| r.as_str().to_owned()),
                score: final_decision.total_score,
                matched_rules: final_decision.matched_rules.clone(),
                rejections: final_decision.rejections.clone(),
                recorded_at: started_at,
            });
        }

        evaluations.push(ShadowEvaluationItem {
            app: app_name,
            source: candidate.source,
            release_id: Some(release_id),
            release_title: release.title.clone(),
            target_kind,
            target_id,
            rustarrr_accepted: final_accepted,
            legacy_action,
            divergence_kind,
            improvement_reason,
            score: final_decision.total_score,
            matched_rules: final_decision.matched_rules,
            rejections: final_decision.rejections,
        });
    }

    store
        .record_release_evaluations_batch(&pending_release_evals)
        .await?;

    let completed_at = config.now.unwrap_or_else(Utc::now);
    let run_record = ShadowRunRecord {
        id: run_id.clone(),
        app: config.app.as_str().to_owned(),
        started_at,
        completed_at,
        candidates_evaluated: evaluations.len() as u64,
        matches: matches_count,
        divergences: divergences_count,
        feed_indexers_ok,
        feed_indexers_failed,
        feed_errors,
        feed_candidates_evaluated,
        history_replay_candidates_evaluated,
        summary: json!({
            "grabs_issued": 0,
            "by_kind": by_kind,
            "by_improvement_reason": by_improvement_reason,
            "intentional_improvements": intentional_improvements_count,
            "regressions": regressions_count,
            "by_app": by_app,
        }),
    };
    let (persisted_run, persisted_divergences) = store
        .record_shadow_run_atomic(&run_record, &pending_divergences)
        .await?;

    Ok(ShadowCycleResult {
        run: persisted_run,
        evaluations,
        divergences: persisted_divergences,
        by_kind,
        by_improvement_reason,
        total_intentional_improvements: intentional_improvements_count,
        total_regressions: regressions_count,
    })
}

pub async fn build_shadow_diff_report(
    store: &Store,
    run_id: Option<&str>,
    app: Option<&str>,
    limit: Option<usize>,
) -> Result<ShadowDiffReport, ShadowError> {
    let all_runs = store.list_shadow_runs(None).await?;
    let mut matching_runs = Vec::new();

    let mut total_evaluated = 0u64;
    let mut total_matches = 0u64;
    let mut total_divergences_from_runs = 0u64;
    let mut total_feed_evaluated = 0u64;
    let mut total_history_replay_evaluated = 0u64;
    let mut total_feed_indexers_ok = 0u64;
    let mut total_feed_indexers_failed = 0u64;
    let mut feed_errors = Vec::new();

    for run in all_runs {
        if let Some(target_run_id) = run_id
            && run.id != target_run_id
        {
            continue;
        }
        match app {
            app_opt if app_opt.is_none_or(|f| run.app == f) => {
                total_evaluated += run.candidates_evaluated;
                total_matches += run.matches;
                total_divergences_from_runs += run.divergences;
                total_feed_evaluated += run.feed_candidates_evaluated;
                total_history_replay_evaluated += run.history_replay_candidates_evaluated;
                total_feed_indexers_ok += run.feed_indexers_ok;
                total_feed_indexers_failed += run.feed_indexers_failed;
                feed_errors.extend(run.feed_errors.iter().cloned());
                matching_runs.push(run);
            }
            Some(app_filter) if run.app == "all" => {
                if let Some(app_stats) = run
                    .summary
                    .get("by_app")
                    .and_then(|m| m.get(app_filter))
                    .and_then(|v| serde_json::from_value::<PerAppStats>(v.clone()).ok())
                {
                    total_evaluated += app_stats.evaluated;
                    total_matches += app_stats.matches;
                    total_divergences_from_runs += app_stats.divergences;
                    total_feed_evaluated += app_stats.feed_evaluated;
                    total_history_replay_evaluated += app_stats.history_replay_evaluated;
                    total_feed_indexers_ok += run.feed_indexers_ok;
                    total_feed_indexers_failed += run.feed_indexers_failed;
                    feed_errors.extend(run.feed_errors.iter().cloned());
                    matching_runs.push(run);
                }
            }
            _ => {}
        }
    }

    let mut full_divergences = store.list_shadow_divergences(run_id, app, None).await?;
    let mut by_kind: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_improvement_reason: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_intentional_improvements = 0u64;
    for div in &full_divergences {
        *by_kind.entry(div.divergence_kind.clone()).or_insert(0) += 1;
        let is_improvement = div.divergence_kind == DivergenceKind::IntentionalImprovement.as_str()
            || div.divergence_kind == DivergenceKind::AiredGuardRejected.as_str()
            || div.improvement_reason.is_some();
        if is_improvement {
            total_intentional_improvements += 1;
            let reason = div.improvement_reason.clone().unwrap_or_else(|| {
                if div.divergence_kind == DivergenceKind::AiredGuardRejected.as_str() {
                    ImprovementReason::AiredGuardRejected.as_str().to_owned()
                } else {
                    "unspecified".to_owned()
                }
            });
            *by_improvement_reason.entry(reason).or_insert(0) += 1;
        }
    }

    let total_divergences = if matching_runs.is_empty() {
        full_divergences.len() as u64
    } else {
        total_divergences_from_runs
    };
    let total_regressions = total_divergences.saturating_sub(total_intentional_improvements);

    if let Some(lim) = limit {
        full_divergences.truncate(lim);
    }

    Ok(ShadowDiffReport {
        total_runs: matching_runs.len() as u64,
        total_evaluated,
        total_matches,
        total_divergences,
        total_intentional_improvements,
        total_regressions,
        total_feed_evaluated,
        total_history_replay_evaluated,
        total_feed_indexers_ok,
        total_feed_indexers_failed,
        feed_errors,
        by_kind,
        by_improvement_reason,
        runs: matching_runs,
        divergences: full_divergences,
    })
}

fn correlation_tier(decision: &LegacyDecision, release: &IndexerRelease) -> Option<u8> {
    if let Some(ref dec_indexer) = decision.indexer_id
        && !dec_indexer.eq_ignore_ascii_case(&release.indexer_id)
    {
        return None;
    }
    if let (Some(dec_size), Some(rel_size)) = (decision.size_bytes, release.size_bytes)
        && dec_size != rel_size
    {
        return None;
    }
    let idx_exact = decision
        .indexer_id
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(&release.indexer_id));
    let size_exact = decision
        .size_bytes
        .zip(release.size_bytes)
        .is_some_and(|(d, r)| d == r);
    Some(match (idx_exact, size_exact) {
        (true, true) => 3,
        (true, false) => 2,
        (false, true) => 1,
        (false, false) => 0,
    })
}

fn sha256_32_hex(raw: &str) -> String {
    let digest = Sha256::digest(raw.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn sanitize_guid(raw: &str) -> String {
    let trimmed = raw.trim();
    let lowered = trimmed.to_ascii_lowercase();
    if lowered.starts_with("http://")
        || lowered.starts_with("https://")
        || lowered.starts_with("magnet:")
    {
        format!("redacted-guid:sha256:{}", sha256_32_hex(trimmed))
    } else {
        raw.to_owned()
    }
}

fn sanitize_release_for_storage(release: &IndexerRelease) -> IndexerRelease {
    let mut clean = release.clone();
    clean.guid = sanitize_guid(&release.guid);
    clean.download_url = None;
    clean.magnet_uri = release.magnet_uri.as_deref().map(sanitize_magnet_uri);
    clean
}

fn sanitize_magnet_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(parsed) = Url::parse(trimmed) else {
        return format!("redacted-magnet:sha256:{}", sha256_32_hex(trimmed));
    };
    if parsed.scheme() != "magnet" {
        return format!("redacted-magnet:sha256:{}", sha256_32_hex(trimmed));
    }
    let mut rebuilt = Url::parse("magnet:?").expect("static magnet base");
    let mut kept_any = false;
    {
        let mut pairs = rebuilt.query_pairs_mut();
        pairs.clear();
        for (k, v) in parsed.query_pairs() {
            let keep = if k.eq_ignore_ascii_case("xt") {
                v.trim().to_ascii_lowercase().starts_with("urn:") && !v.contains("://")
            } else if k.eq_ignore_ascii_case("dn") {
                !v.contains("://")
            } else if k.eq_ignore_ascii_case("xl") {
                !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
            } else {
                false
            };
            if keep {
                pairs.append_pair(&k, &v);
                kept_any = true;
            }
        }
    }
    if kept_any {
        rebuilt.to_string()
    } else {
        format!("redacted-magnet:sha256:{}", sha256_32_hex(trimmed))
    }
}

const BUILTIN_SCORING_REJECTIONS: &[&str] = &[
    "quality_not_allowed",
    "below_min_format_score",
    "upgrades_not_allowed",
    "not_an_upgrade_lower_quality",
    "quality_cutoff_already_met",
    "cf_score_cutoff_already_met",
    "not_an_upgrade_cf_score",
    "pack_no_wanted_seasons",
    "pack_contains_unwanted_seasons",
    "pack_missing_wanted_seasons",
];

fn has_clean_rego_custom_rejection(rejections: &[String]) -> bool {
    rejections.iter().any(|r| {
        !r.starts_with("aired_guard:")
            && !r.starts_with("payload_rejected:")
            && !r.starts_with("ambiguous_legacy_match:")
            && !BUILTIN_SCORING_REJECTIONS.contains(&r.as_str())
    })
}

fn is_multi_season_pack_policy_rejection(rejections: &[String]) -> bool {
    rejections.iter().any(|r| {
        matches!(
            r.as_str(),
            "pack_no_wanted_seasons"
                | "pack_contains_unwanted_seasons"
                | "pack_missing_wanted_seasons"
        )
    })
}

fn is_honest_anime_source_rejection(
    parsed: &ParsedRelease,
    kind: MediaKind,
    rejections: &[String],
) -> bool {
    matches!(kind, MediaKind::Anime | MediaKind::Series)
        && parsed.quality.source == QualitySource::Unknown
        && parsed.quality.resolution != Resolution::Unknown
        && rejections.len() == 1
        && rejections[0] == "quality_not_allowed"
}

struct DivergenceObservation<'a> {
    parsed: &'a ParsedRelease,
    kind: MediaKind,
    final_accepted: bool,
    policy_accepted: bool,
    aired_guard_rejected: bool,
    aired_guard_episode_already_aired: bool,
    payload_rejected: bool,
    mediaprobe_changed_decision: bool,
    policy_rejections: &'a [String],
    score: i32,
    legacy_action: LegacyAction,
    legacy_cf_score: Option<i32>,
}

fn classify_divergence(
    obs: &DivergenceObservation<'_>,
) -> (DivergenceKind, Option<ImprovementReason>) {
    match (obs.final_accepted, obs.legacy_action) {
        (true, LegacyAction::Grabbed) => {
            if let Some(legacy_score) = obs.legacy_cf_score
                && legacy_score != obs.score
            {
                (DivergenceKind::ScoreMismatch, None)
            } else {
                (DivergenceKind::Match, None)
            }
        }
        (false, LegacyAction::Grabbed) => {
            if obs.payload_rejected {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::PayloadRejected),
                )
            } else if obs.policy_accepted
                && obs.aired_guard_rejected
                && !obs.aired_guard_episode_already_aired
            {
                (
                    DivergenceKind::AiredGuardRejected,
                    Some(ImprovementReason::AiredGuardRejected),
                )
            } else if obs.mediaprobe_changed_decision {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::MediaprobeGroundTruth),
                )
            } else if has_clean_rego_custom_rejection(obs.policy_rejections) {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::CleanRegoRejection),
                )
            } else if is_multi_season_pack_policy_rejection(obs.policy_rejections) {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::MultiSeasonPack),
                )
            } else if is_honest_anime_source_rejection(obs.parsed, obs.kind, obs.policy_rejections)
            {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::HonestAnimeSource),
                )
            } else {
                (DivergenceKind::LegacyGrabbedRustarrrRejected, None)
            }
        }
        (true, LegacyAction::NotGrabbed | LegacyAction::Rejected) => {
            if obs.mediaprobe_changed_decision {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::MediaprobeGroundTruth),
                )
            } else if obs.parsed.release_type == ReleaseType::SeasonPack
                && obs.parsed.seasons.len() > 1
            {
                (
                    DivergenceKind::IntentionalImprovement,
                    Some(ImprovementReason::MultiSeasonPack),
                )
            } else {
                (DivergenceKind::RustarrrAcceptedLegacyNotGrabbed, None)
            }
        }
        (false, LegacyAction::NotGrabbed | LegacyAction::Rejected) => (DivergenceKind::Match, None),
    }
}

fn history_to_legacy_decisions(entries: &[HistoryEntryRecord]) -> Vec<LegacyDecision> {
    entries
        .iter()
        .filter_map(|entry| {
            let source_title = entry.source_title.as_ref()?.trim();
            if source_title.is_empty() {
                return None;
            }
            let action = match entry.event_type.as_str() {
                "grabbed" => LegacyAction::Grabbed,
                "downloadFailed" | "downloadIgnored" => LegacyAction::Rejected,
                _ => return None,
            };
            let indexer_id = entry
                .payload
                .get("indexer")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let size_bytes = entry.payload.get("size_bytes").and_then(|v| v.as_u64());
            Some(LegacyDecision {
                app: entry.source_app.clone(),
                release_title: source_title.to_owned(),
                action,
                title_id: entry.title_id.clone(),
                episode_id: entry.episode_id.clone(),
                custom_format_score: entry.custom_format_score,
                occurred_at: Some(entry.occurred_at),
                event_id: Some(entry.source_id.clone()),
                size_bytes,
                indexer_id,
            })
        })
        .collect()
}

fn resolve_effective_profile(
    title: &Title,
    profiles_by_id: &HashMap<&str, &ProfileRecord>,
    all_profiles: &[ProfileRecord],
) -> (String, EffectiveQualityProfile) {
    let record = title
        .profile_id
        .as_deref()
        .and_then(|id| profiles_by_id.get(id).copied())
        .or_else(|| all_profiles.iter().find(|p| p.kind == title.kind))
        .or_else(|| all_profiles.first());

    if let Some(rec) = record {
        return (
            rec.id.clone(),
            profile_record_to_effective_profile(rec, title.kind),
        );
    }

    (
        "default-permissive".to_owned(),
        EffectiveQualityProfile::Legacy(default_permissive_profile("Default", 0, true)),
    )
}

fn default_permissive_profile(
    name: &str,
    cutoff_score: i32,
    upgrade_allowed: bool,
) -> QualityProfile {
    QualityProfile {
        name: name.to_owned(),
        upgrade_allowed,
        cutoff_name: Some("Bluray-1080p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: cutoff_score,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("SDTV", true),
            QualityProfileItem::leaf("WEBDL-480p", true),
            QualityProfileItem::leaf("WEBRip-480p", true),
            QualityProfileItem::leaf("DVD", true),
            QualityProfileItem::leaf("HDTV-720p", true),
            QualityProfileItem::leaf("WEBDL-720p", true),
            QualityProfileItem::leaf("WEBRip-720p", true),
            QualityProfileItem::leaf("Bluray-720p", true),
            QualityProfileItem::leaf("HDTV-1080p", true),
            QualityProfileItem::leaf("WEBDL-1080p", true),
            QualityProfileItem::leaf("WEBRip-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p", true),
            QualityProfileItem::leaf("Remux-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p Remux", true),
            QualityProfileItem::leaf("HDTV-2160p", true),
            QualityProfileItem::leaf("WEBDL-2160p", true),
            QualityProfileItem::leaf("WEBRip-2160p", true),
            QualityProfileItem::leaf("Bluray-2160p", true),
            QualityProfileItem::leaf("Remux-2160p", true),
            QualityProfileItem::leaf("Bluray-2160p Remux", true),
        ],
        format_scores: BTreeMap::new(),
    }
}

pub(crate) fn match_release_to_title<'a>(
    release_title: &str,
    titles: &'a [Title],
) -> Option<&'a Title> {
    let movie_parsed = parse_release(release_title, MediaKind::Movie);
    let series_parsed = parse_release(release_title, MediaKind::Series);

    let movie_key = normalize_title_name(&movie_parsed.title);
    let series_key = normalize_title_name(&series_parsed.title);
    let has_episode_marker = series_parsed.season.is_some()
        || !series_parsed.episodes.is_empty()
        || !series_parsed.absolute_episodes.is_empty();

    for title in titles {
        let candidate_names = std::iter::once(title.name.as_str())
            .chain(title.aliases.iter().map(String::as_str))
            .map(normalize_title_name)
            .filter(|n| !n.is_empty());

        match title.kind {
            MediaKind::Movie
                if !has_episode_marker
                    && candidate_names.clone().any(|n| n == movie_key)
                    && title
                        .year
                        .zip(movie_parsed.year)
                        .is_none_or(|(ty, py)| ty.abs_diff(py) <= 1) =>
            {
                return Some(title);
            }
            MediaKind::Series | MediaKind::Anime
                if has_episode_marker && candidate_names.clone().any(|n| n == series_key) =>
            {
                return Some(title);
            }
            _ => {}
        }
    }

    for title in titles {
        let candidate_names = std::iter::once(title.name.as_str())
            .chain(title.aliases.iter().map(String::as_str))
            .map(normalize_title_name)
            .filter(|n| !n.is_empty());
        let probe = match title.kind {
            MediaKind::Movie => &movie_key,
            MediaKind::Series | MediaKind::Anime => &series_key,
        };
        if !probe.is_empty() && candidate_names.clone().any(|n| n == *probe) {
            return Some(title);
        }
    }

    None
}

pub(crate) fn match_parsed_episode<'a>(
    parsed: &rustarrr_domain::ParsedRelease,
    episodes: &'a [Episode],
) -> Option<&'a Episode> {
    if let (Some(season), Some(&ep_num)) = (parsed.season, parsed.episodes.first())
        && let Some(found) = episodes
            .iter()
            .find(|e| e.season_number == season && e.episode_number == ep_num)
    {
        return Some(found);
    }
    if let Some(&abs) = parsed.absolute_episodes.first()
        && let Some(found) = episodes.iter().find(|e| e.absolute_number == Some(abs))
    {
        return Some(found);
    }
    None
}

fn normalize_title_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn normalize_release_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aired_guard_rejection_on_already_aired_episode_is_regression_not_improvement() {
        let parsed = parse_release(
            "[SubsPlease] Amber Blade S01E02 1080p WEB-DL AAC2.0 H.264",
            MediaKind::Anime,
        );
        let (kind, reason) = classify_divergence(&DivergenceObservation {
            parsed: &parsed,
            kind: MediaKind::Anime,
            final_accepted: false,
            policy_accepted: true,
            aired_guard_rejected: true,
            aired_guard_episode_already_aired: true,
            payload_rejected: false,
            mediaprobe_changed_decision: false,
            policy_rejections: &[],
            score: 100,
            legacy_action: LegacyAction::Grabbed,
            legacy_cf_score: Some(100),
        });
        assert_eq!(kind, DivergenceKind::LegacyGrabbedRustarrrRejected);
        assert_eq!(reason, None);

        let (future_kind, future_reason) = classify_divergence(&DivergenceObservation {
            parsed: &parsed,
            kind: MediaKind::Anime,
            final_accepted: false,
            policy_accepted: true,
            aired_guard_rejected: true,
            aired_guard_episode_already_aired: false,
            payload_rejected: false,
            mediaprobe_changed_decision: false,
            policy_rejections: &[],
            score: 100,
            legacy_action: LegacyAction::Grabbed,
            legacy_cf_score: Some(100),
        });
        assert_eq!(future_kind, DivergenceKind::AiredGuardRejected);
        assert_eq!(future_reason, Some(ImprovementReason::AiredGuardRejected));
    }
}
