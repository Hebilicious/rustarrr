use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures::future::join_all;
use rustarrr_domain::{
    CanonStatus as DomainCanonStatus, DownloadProtocol as DomainProtocol,
    DownloadState as DomainDownloadState, Episode, EpisodeMetadata, ExtensionError,
    ExternalIds as DomainExternalIds, HealthIssue as DomainHealthIssue,
    HealthSeverity as DomainHealthSeverity, Indexer, IndexerQuery, IndexerRelease, MediaFile,
    MediaKind as DomainMediaKind, PolicyDecision, RuleScore as DomainRuleScore, SubtitleFile,
    Title, TitleMetadata,
};
use rustarrr_indexers::backoff::classify_error;
use rustarrr_indexers::{
    AttemptGate, BackoffEvent, BackoffMachine, BackoffPolicy, BackoffState, CardigannIndexer,
    CardigannOptions, DefinitionLoader, FailureKind, FanoutReport, IndexerOutcome, KnabenConfig,
    KnabenIndexer, SubsPleaseConfig, SubsPleaseIndexer, TorznabConfig, TorznabIndexer,
};
use rustarrr_meta::{MetadataRouter, evaluate_aired_guard};
use rustarrr_parse::parse_release;
use rustarrr_policy::{
    AppDialect, PlaysCachePolicy, QualityProfile as PolicyQualityProfile, QualityProfileItem,
    RegoModuleSource, ReleaseEvaluationInput, ScoringEngine,
};
use rustarrr_store::{IndexerRecord, ProfileRecord, RulePackRecord};
use serde_json::{Value, json};

use crate::schema::{
    CanonStatus, DownloadProtocol, DownloadState, EpisodeSummary, ExternalIds, HealthIssue,
    HealthSeverity, IndexerSummary, MediaFileSummary, MediaKind, PolicyDecisionSummary, PolicyKind,
    PolicyPack, QualityProfile, RuleScore, SubtitleSummary,
};

struct NamedIndexer {
    id: String,
    inner: Arc<dyn Indexer>,
}

impl Indexer for NamedIndexer {
    fn id(&self) -> &str {
        &self.id
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        query: &'life1 IndexerQuery,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<IndexerRelease>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let id = self.id.clone();
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let mut items = inner.search(query).await?;
            for item in &mut items {
                item.indexer_id = id.clone();
            }
            Ok(items)
        })
    }

    fn feed<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<IndexerRelease>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let id = self.id.clone();
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let mut items = inner.feed().await?;
            for item in &mut items {
                item.indexer_id = id.clone();
            }
            Ok(items)
        })
    }

    fn test<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<Box<dyn Future<Output = Result<(), ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { inner.test().await })
    }
}

pub struct ManagedIndexerTarget {
    pub indexer: Arc<dyn Indexer>,
    pub backoff: Arc<Mutex<BackoffMachine>>,
    pub timeout: Duration,
}

struct ProbeGuard {
    backoff: Arc<Mutex<BackoffMachine>>,
    attempt_id: u64,
    is_probe: bool,
    settled: bool,
}

impl ProbeGuard {
    fn disarm(&mut self) {
        self.settled = true;
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if self.is_probe
            && !self.settled
            && let Ok(mut guard) = self.backoff.lock()
        {
            guard.apply(
                BackoffEvent::ProbeCancelled {
                    attempt_id: self.attempt_id,
                },
                Utc::now(),
            );
        }
    }
}

pub struct IndexerRuntime {
    entries: HashMap<String, ManagedIndexerTarget>,
    policy: BackoffPolicy,
    pub definition_loader: Option<DefinitionLoader>,
    pub default_timeout: Duration,
}

impl IndexerRuntime {
    pub fn new(default_timeout: Duration, definition_loader: Option<DefinitionLoader>) -> Self {
        Self {
            entries: HashMap::new(),
            policy: BackoffPolicy::default(),
            definition_loader,
            default_timeout,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Indexer>> {
        self.entries.get(id).map(|e| Arc::clone(&e.indexer))
    }

    pub fn register(&mut self, indexer: Arc<dyn Indexer>) {
        let id = indexer.id().to_owned();
        if let Some(existing) = self.entries.get_mut(&id) {
            existing.indexer = indexer;
        } else {
            self.entries.insert(
                id,
                ManagedIndexerTarget {
                    indexer,
                    backoff: Arc::new(Mutex::new(BackoffMachine::new(self.policy))),
                    timeout: self.default_timeout,
                },
            );
        }
    }

    pub fn seed_backoff(
        &mut self,
        indexer_id: &str,
        until: Option<DateTime<Utc>>,
        cause: Option<String>,
    ) {
        let Some(entry) = self.entries.get(indexer_id) else {
            return;
        };
        let now = Utc::now();
        let Ok(mut guard) = entry.backoff.lock() else {
            return;
        };
        match until {
            Some(dt) if dt > now => {
                let remaining = (dt - now).num_seconds().max(1) as u64;
                guard.apply(
                    BackoffEvent::Failure {
                        attempt_id: None,
                        cause: cause.unwrap_or_else(|| "Indexer backed off".to_owned()),
                        kind: FailureKind::Other,
                        retry_after_secs: Some(remaining),
                    },
                    now,
                );
            }
            _ => {
                guard.apply(BackoffEvent::Success { attempt_id: None }, now);
            }
        }
    }

    pub fn record_test_success(&self, indexer_id: &str) {
        if let Some(entry) = self.entries.get(indexer_id)
            && let Ok(mut guard) = entry.backoff.lock()
        {
            guard.apply(BackoffEvent::Success { attempt_id: None }, Utc::now());
        }
    }

    pub fn record_test_failure(
        &self,
        indexer_id: &str,
        err: &ExtensionError,
    ) -> Option<DateTime<Utc>> {
        let entry = self.entries.get(indexer_id)?;
        let (kind, cause, retry_after_secs) = classify_error(err);
        let Ok(mut guard) = entry.backoff.lock() else {
            return None;
        };
        let state = guard.apply(
            BackoffEvent::Failure {
                attempt_id: None,
                cause,
                kind,
                retry_after_secs,
            },
            Utc::now(),
        );
        match state {
            BackoffState::Degraded { next_retry_at, .. }
            | BackoffState::Tripped { next_retry_at, .. }
            | BackoffState::Probing { next_retry_at, .. } => Some(*next_retry_at),
            BackoffState::Healthy => None,
        }
    }

    pub fn snapshot_targets(&self, filter_ids: Option<&[String]>) -> Vec<ManagedIndexerTarget> {
        let ids: Vec<String> = match filter_ids {
            Some(requested) => requested.to_vec(),
            None => {
                let mut all: Vec<String> = self.entries.keys().cloned().collect();
                all.sort();
                all
            }
        };
        ids.into_iter()
            .filter_map(|id| {
                self.entries.get(&id).map(|e| ManagedIndexerTarget {
                    indexer: Arc::clone(&e.indexer),
                    backoff: Arc::clone(&e.backoff),
                    timeout: e.timeout,
                })
            })
            .collect()
    }

    pub fn health_issues(&self) -> Vec<DomainHealthIssue> {
        let mut ids: Vec<&String> = self.entries.keys().collect();
        ids.sort();
        let mut issues = Vec::new();
        for id in ids {
            if let Some(entry) = self.entries.get(id)
                && let Ok(guard) = entry.backoff.lock()
                && let Some(issue) = guard.health_issue(&format!("indexer:{id}"))
            {
                issues.push(issue);
            }
        }
        issues
    }

    pub async fn instantiate_from_record(
        &self,
        record: &IndexerRecord,
    ) -> Result<Arc<dyn Indexer>, String> {
        let def = record.definition.trim().to_ascii_lowercase();
        let base_url = record
            .settings
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let api_key = record
            .settings
            .get("api_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let solver_url = record
            .settings
            .get("solver_url")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match def.as_str() {
            "torznab" => {
                let Some(url) = base_url else {
                    return Err("torznab indexer requires base_url".to_owned());
                };
                let mut cfg = TorznabConfig::new(record.id.clone(), url);
                cfg.api_key = api_key.map(str::to_owned);
                cfg.timeout = self.default_timeout;
                cfg.solver_url = solver_url.map(str::to_owned);
                let indexer = TorznabIndexer::new(cfg).map_err(|err| err.to_string())?;
                Ok(Arc::new(indexer))
            }
            "knaben" => {
                let mut cfg = KnabenConfig {
                    id: record.id.clone(),
                    solver_url: solver_url.map(str::to_owned),
                    timeout: self.default_timeout,
                    ..KnabenConfig::default()
                };
                if let Some(url) = base_url {
                    cfg.api_url = url.to_owned();
                }
                let indexer = KnabenIndexer::new(cfg).map_err(|err| err.to_string())?;
                Ok(Arc::new(indexer))
            }
            "subsplease" => {
                let mut cfg = SubsPleaseConfig {
                    id: record.id.clone(),
                    solver_url: solver_url.map(str::to_owned),
                    timeout: self.default_timeout,
                    ..SubsPleaseConfig::default()
                };
                if let Some(url) = base_url {
                    cfg.base_url = url.to_owned();
                }
                let indexer = SubsPleaseIndexer::new(cfg).map_err(|err| err.to_string())?;
                Ok(Arc::new(indexer))
            }
            _ => {
                let loader = match &self.definition_loader {
                    Some(l) => l.clone(),
                    None => DefinitionLoader::new(None, self.default_timeout)
                        .map_err(|err| err.to_string())?,
                };
                let definition = loader.load(&def).await.map_err(|err| err.to_string())?;
                let opts = CardigannOptions {
                    site_link_override: base_url.map(str::to_owned),
                    solver_url: solver_url.map(str::to_owned),
                    timeout: self.default_timeout,
                    ..CardigannOptions::default()
                };
                let indexer =
                    CardigannIndexer::new(definition, opts).map_err(|err| err.to_string())?;
                Ok(Arc::new(NamedIndexer {
                    id: record.id.clone(),
                    inner: Arc::new(indexer),
                }))
            }
        }
    }
}

pub async fn run_indexer_fanout(
    targets: Vec<ManagedIndexerTarget>,
    query: &IndexerQuery,
) -> FanoutReport {
    let now = Utc::now();
    let futures = targets.into_iter().map(|target| async move {
        let indexer_id = target.indexer.id().to_owned();
        let reserved = {
            let Ok(mut guard) = target.backoff.lock() else {
                return IndexerOutcome::Failed {
                    indexer_id,
                    cause: "indexer backoff lock poisoned".to_owned(),
                    retry_after: None,
                };
            };
            match guard.begin_attempt(now) {
                AttemptGate::Allowed { attempt_id } => Ok((attempt_id, false)),
                AttemptGate::ProbeReserved { attempt_id } => Ok((attempt_id, true)),
                AttemptGate::Blocked { retry_after, cause }
                | AttemptGate::ProbeInFlight { retry_after, cause } => Err((retry_after, cause)),
            }
        };
        let (attempt_id, is_probe) = match reserved {
            Ok(pair) => pair,
            Err((retry_after, cause)) => {
                return IndexerOutcome::BackedOff {
                    indexer_id,
                    cause,
                    retry_after,
                };
            }
        };

        let mut guard = ProbeGuard {
            backoff: Arc::clone(&target.backoff),
            attempt_id,
            is_probe,
            settled: false,
        };
        let result = tokio::time::timeout(target.timeout, target.indexer.search(query)).await;
        let settled_at = Utc::now();
        let attempt_opt = (attempt_id > 0).then_some(attempt_id);

        let outcome = match result {
            Ok(Ok(releases)) => {
                if let Ok(mut b) = target.backoff.lock() {
                    b.apply(
                        BackoffEvent::Success {
                            attempt_id: attempt_opt,
                        },
                        settled_at,
                    );
                }
                IndexerOutcome::Succeeded {
                    indexer_id,
                    releases,
                }
            }
            Ok(Err(err)) => {
                let (kind, cause, retry_after_secs) = classify_error(&err);
                let retry_after = record_backoff_failure(
                    &target.backoff,
                    attempt_opt,
                    cause.clone(),
                    kind,
                    retry_after_secs,
                    settled_at,
                );
                IndexerOutcome::Failed {
                    indexer_id,
                    cause,
                    retry_after,
                }
            }
            Err(_) => {
                let cause = format!("indexer timed out after {}ms", target.timeout.as_millis());
                let retry_after = record_backoff_failure(
                    &target.backoff,
                    attempt_opt,
                    cause.clone(),
                    FailureKind::Timeout,
                    None,
                    settled_at,
                );
                IndexerOutcome::Failed {
                    indexer_id,
                    cause,
                    retry_after,
                }
            }
        };
        guard.disarm();
        outcome
    });

    let outcomes = join_all(futures).await;
    let mut seen = HashSet::new();
    let mut releases = Vec::new();
    for outcome in &outcomes {
        if let IndexerOutcome::Succeeded {
            releases: batch, ..
        } = outcome
        {
            for rel in batch {
                let key = rel
                    .info_hash
                    .as_deref()
                    .map(|h| format!("ih:{}", h.to_ascii_lowercase()))
                    .or_else(|| {
                        rel.magnet_uri
                            .as_deref()
                            .map(|m| format!("mag:{}", m.to_ascii_lowercase()))
                    })
                    .unwrap_or_else(|| format!("guid:{}:{}", rel.indexer_id, rel.guid));
                if seen.insert(key) {
                    releases.push(rel.clone());
                }
            }
        }
    }
    FanoutReport { releases, outcomes }
}

fn record_backoff_failure(
    backoff: &Mutex<BackoffMachine>,
    attempt_id: Option<u64>,
    cause: String,
    kind: FailureKind,
    retry_after_secs: Option<u64>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let Ok(mut guard) = backoff.lock() else {
        return None;
    };
    match guard.apply(
        BackoffEvent::Failure {
            attempt_id,
            cause,
            kind,
            retry_after_secs,
        },
        now,
    ) {
        BackoffState::Degraded { next_retry_at, .. }
        | BackoffState::Tripped { next_retry_at, .. }
        | BackoffState::Probing { next_retry_at, .. } => Some(*next_retry_at),
        BackoffState::Healthy => None,
    }
}

pub fn validate_policy_source(
    policy_id: &str,
    kind: PolicyKind,
    rego_source: &str,
) -> Result<(), String> {
    if !rego_source.contains("package ") {
        return Err("Rego policy source must declare a package.".to_owned());
    }
    match kind {
        PolicyKind::Lifecycle if rego_source.contains("package rustarrr.lifecycle.plays_cache") => {
            PlaysCachePolicy::from_rego(rego_source)
                .map(|_| ())
                .map_err(|err| err.to_string())
        }
        PolicyKind::Scoring | PolicyKind::Lifecycle => {
            ScoringEngine::from_rego_modules(vec![RegoModuleSource {
                id: format!("{policy_id}.rego"),
                content: rego_source.to_owned(),
            }])
            .map(|_| ())
            .map_err(|err| err.to_string())
        }
    }
}

pub fn build_scoring_engine(packs: &[RulePackRecord]) -> Result<ScoringEngine, String> {
    let modules: Vec<RegoModuleSource> = packs
        .iter()
        .filter(|pack| pack.enabled && policy_kind_from_record(pack) == PolicyKind::Scoring)
        .map(|pack| RegoModuleSource {
            id: format!("pack_{}.rego", pack.id),
            content: pack.rego_source.clone(),
        })
        .collect();
    ScoringEngine::from_rego_modules(modules).map_err(|err| err.to_string())
}

pub fn normalize_cutoff_name(raw: &str, dialect: AppDialect) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "web_dl_1080p" | "webdl-1080p" | "web-dl-1080p" => "WEBDL-1080p".to_owned(),
        "web_rip_1080p" | "webrip-1080p" => "WEBRip-1080p".to_owned(),
        "hdtv_1080p" | "hdtv-1080p" => "HDTV-1080p".to_owned(),
        "bluray_1080p" | "bluray-1080p" => "Bluray-1080p".to_owned(),
        "remux_1080p" | "remux-1080p" | "bluray-1080p remux" => match dialect {
            AppDialect::Radarr => "Remux-1080p".to_owned(),
            AppDialect::Sonarr => "Bluray-1080p Remux".to_owned(),
        },
        "web_dl_2160p" | "webdl-2160p" | "web-dl-2160p" => "WEBDL-2160p".to_owned(),
        "web_rip_2160p" | "webrip-2160p" => "WEBRip-2160p".to_owned(),
        "bluray_2160p" | "bluray-2160p" => "Bluray-2160p".to_owned(),
        "remux_2160p" | "remux-2160p" | "bluray-2160p remux" => match dialect {
            AppDialect::Radarr => "Remux-2160p".to_owned(),
            AppDialect::Sonarr => "Bluray-2160p Remux".to_owned(),
        },
        "web_dl_720p" | "webdl-720p" => "WEBDL-720p".to_owned(),
        "web_rip_720p" | "webrip-720p" => "WEBRip-720p".to_owned(),
        "hdtv_720p" | "hdtv-720p" => "HDTV-720p".to_owned(),
        "bluray_720p" | "bluray-720p" => "Bluray-720p".to_owned(),
        _ => raw.trim().to_owned(),
    }
}

pub fn default_quality_items(dialect: AppDialect) -> Vec<QualityProfileItem> {
    let (remux_1080, remux_2160) = match dialect {
        AppDialect::Radarr => ("Remux-1080p", "Remux-2160p"),
        AppDialect::Sonarr => ("Bluray-1080p Remux", "Bluray-2160p Remux"),
    };
    vec![
        QualityProfileItem::leaf("SDTV", true),
        QualityProfileItem::leaf("WEBRip-480p", true),
        QualityProfileItem::leaf("WEBDL-480p", true),
        QualityProfileItem::leaf("DVD", true),
        QualityProfileItem::leaf("Bluray-480p", true),
        QualityProfileItem::leaf("HDTV-720p", true),
        QualityProfileItem::leaf("WEBRip-720p", true),
        QualityProfileItem::leaf("WEBDL-720p", true),
        QualityProfileItem::leaf("Bluray-720p", true),
        QualityProfileItem::leaf("HDTV-1080p", true),
        QualityProfileItem::leaf("WEBRip-1080p", true),
        QualityProfileItem::leaf("WEBDL-1080p", true),
        QualityProfileItem::leaf("Bluray-1080p", true),
        QualityProfileItem::leaf(remux_1080, true),
        QualityProfileItem::leaf("HDTV-2160p", true),
        QualityProfileItem::leaf("WEBRip-2160p", true),
        QualityProfileItem::leaf("WEBDL-2160p", true),
        QualityProfileItem::leaf("Bluray-2160p", true),
        QualityProfileItem::leaf(remux_2160, true),
    ]
}

pub fn profile_record_to_policy_profile(
    record: &ProfileRecord,
    kind: DomainMediaKind,
) -> PolicyQualityProfile {
    let dialect = match kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };

    let items = record
        .config
        .get("items")
        .and_then(|v| serde_json::from_value::<Vec<QualityProfileItem>>(v.clone()).ok())
        .filter(|items| !items.is_empty())
        .unwrap_or_else(|| default_quality_items(dialect));

    let format_scores = record
        .config
        .get("format_scores")
        .and_then(|v| serde_json::from_value::<BTreeMap<String, i32>>(v.clone()).ok())
        .unwrap_or_default();

    let cutoff_name = record
        .config
        .get("cutoff_name")
        .or_else(|| record.config.get("cutoff"))
        .and_then(Value::as_str)
        .map(|s| normalize_cutoff_name(s, dialect));

    let min_format_score = record
        .config
        .get("min_format_score")
        .or_else(|| record.config.get("min_custom_format_score"))
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(0);

    let cutoff_format_score = record
        .config
        .get("cutoff_format_score")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(record.cutoff_score);

    let min_upgrade_format_score = record
        .config
        .get("min_upgrade_format_score")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .unwrap_or(1);

    PolicyQualityProfile {
        name: record.name.clone(),
        upgrade_allowed: record.upgrade_allowed,
        cutoff_name,
        min_format_score,
        cutoff_format_score,
        min_upgrade_format_score,
        items,
        format_scores,
    }
}

pub fn evaluate_release_for_title(
    engine: &ScoringEngine,
    profile: &PolicyQualityProfile,
    title: &Title,
    episodes: &[Episode],
    release_title: &str,
    size_bytes: Option<u64>,
) -> Result<(rustarrr_domain::ParsedRelease, PolicyDecision), String> {
    let dialect = match title.kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };
    let parsed = parse_release(release_title, title.kind);
    let mut eval_input = ReleaseEvaluationInput::new(dialect, parsed.clone());
    eval_input.size_bytes = size_bytes;
    let mut decision = engine
        .evaluate(profile, &eval_input)
        .map_err(|err| err.to_string())?;

    if matches!(title.kind, DomainMediaKind::Series | DomainMediaKind::Anime)
        && (title.aired_episode_count.is_some() || !episodes.is_empty())
    {
        let meta = TitleMetadata {
            name: title.name.clone(),
            kind: title.kind,
            year: title.year,
            aliases: title.aliases.clone(),
            external_ids: title.external_ids.clone(),
            aired_episode_count: title.aired_episode_count,
            episodes: episodes
                .iter()
                .map(|ep| EpisodeMetadata {
                    season_number: ep.season_number,
                    episode_number: ep.episode_number,
                    absolute_number: ep.absolute_number,
                    name: ep.name.clone(),
                    air_date: ep.air_date,
                    canon_status: ep.canon_status,
                })
                .collect(),
        };
        let guard = evaluate_aired_guard(&parsed, &meta, None, Utc::now());
        if !guard.allowed {
            decision.accepted = false;
            for rej in guard.rejections {
                decision.rejections.push(format!("aired_guard: {rej}"));
            }
        }
    }

    Ok((parsed, decision))
}

pub fn default_profile_record() -> ProfileRecord {
    ProfileRecord {
        id: "default-1080p".to_owned(),
        name: "HD-1080p".to_owned(),
        kind: DomainMediaKind::Movie,
        cutoff_score: 0,
        upgrade_allowed: true,
        required_subtitle_languages: vec!["en".to_owned()],
        config: json!({
            "cutoff": "web_dl_1080p",
            "min_format_score": 0,
            "cutoff_format_score": 0,
            "min_upgrade_format_score": 1,
        }),
    }
}

pub fn profile_record_to_schema(record: &ProfileRecord) -> QualityProfile {
    let cutoff = record
        .config
        .get("cutoff")
        .or_else(|| record.config.get("cutoff_name"))
        .and_then(Value::as_str)
        .unwrap_or("web_dl_1080p")
        .to_owned();
    let min_custom_format_score = record
        .config
        .get("min_format_score")
        .or_else(|| record.config.get("min_custom_format_score"))
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .unwrap_or(0);
    QualityProfile {
        profile_id: record.id.clone(),
        name: record.name.clone(),
        cutoff,
        upgrade_allowed: record.upgrade_allowed,
        min_custom_format_score,
        wanted_subtitle_languages: record.required_subtitle_languages.clone(),
    }
}

pub fn policy_kind_from_record(record: &RulePackRecord) -> PolicyKind {
    if record.version.starts_with("lifecycle")
        || record.rego_source.contains("package rustarrr.lifecycle")
    {
        PolicyKind::Lifecycle
    } else {
        PolicyKind::Scoring
    }
}

pub fn rule_pack_to_schema(record: &RulePackRecord) -> PolicyPack {
    PolicyPack {
        policy_id: record.id.clone(),
        name: record.name.clone(),
        kind: policy_kind_from_record(record),
        rego_source: record.rego_source.clone(),
        enabled: record.enabled,
    }
}

pub fn indexer_record_to_schema(record: &IndexerRecord) -> IndexerSummary {
    let base_url = record
        .settings
        .get("base_url")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let solver_url = record
        .settings
        .get("solver_url")
        .and_then(Value::as_str)
        .map(str::to_owned);
    IndexerSummary {
        indexer_id: record.id.clone(),
        name: record.name.clone(),
        definition: record.definition.clone(),
        base_url,
        priority: u32::try_from(record.priority).unwrap_or(50),
        enabled: record.enabled,
        solver_url,
    }
}

pub fn to_domain_kind(kind: MediaKind) -> DomainMediaKind {
    match kind {
        MediaKind::Movie => DomainMediaKind::Movie,
        MediaKind::Series => DomainMediaKind::Series,
        MediaKind::Anime => DomainMediaKind::Anime,
    }
}

pub fn from_domain_kind(kind: DomainMediaKind) -> MediaKind {
    match kind {
        DomainMediaKind::Movie => MediaKind::Movie,
        DomainMediaKind::Series => MediaKind::Series,
        DomainMediaKind::Anime => MediaKind::Anime,
    }
}

pub fn from_domain_canon(status: DomainCanonStatus) -> CanonStatus {
    match status {
        DomainCanonStatus::Unknown => CanonStatus::Unknown,
        DomainCanonStatus::Canon => CanonStatus::Canon,
        DomainCanonStatus::Filler => CanonStatus::Filler,
        DomainCanonStatus::MixedCanonFiller => CanonStatus::MixedCanonFiller,
    }
}

pub fn to_domain_protocol(protocol: DownloadProtocol) -> DomainProtocol {
    match protocol {
        DownloadProtocol::RealDebrid => DomainProtocol::RealDebrid,
        DownloadProtocol::BitTorrent => DomainProtocol::BitTorrent,
        DownloadProtocol::QBittorrent => DomainProtocol::QBittorrent,
    }
}

pub fn from_domain_protocol(protocol: DomainProtocol) -> DownloadProtocol {
    match protocol {
        DomainProtocol::RealDebrid => DownloadProtocol::RealDebrid,
        DomainProtocol::BitTorrent => DownloadProtocol::BitTorrent,
        DomainProtocol::QBittorrent => DownloadProtocol::QBittorrent,
    }
}

pub fn to_domain_download_state(state: DownloadState) -> DomainDownloadState {
    match state {
        DownloadState::Queued => DomainDownloadState::Queued,
        DownloadState::Resolving => DomainDownloadState::Resolving,
        DownloadState::Downloading => DomainDownloadState::Downloading,
        DownloadState::Completed => DomainDownloadState::Completed,
        DownloadState::Seeding => DomainDownloadState::Seeding,
        DownloadState::Paused => DomainDownloadState::Paused,
        DownloadState::Failed => DomainDownloadState::Failed,
        DownloadState::ReroutedToBitTorrent => DomainDownloadState::ReroutedToBitTorrent,
    }
}

pub fn from_domain_download_state(state: DomainDownloadState) -> DownloadState {
    match state {
        DomainDownloadState::Queued => DownloadState::Queued,
        DomainDownloadState::Resolving => DownloadState::Resolving,
        DomainDownloadState::Downloading => DownloadState::Downloading,
        DomainDownloadState::Completed => DownloadState::Completed,
        DomainDownloadState::Seeding => DownloadState::Seeding,
        DomainDownloadState::Paused => DownloadState::Paused,
        DomainDownloadState::Failed => DownloadState::Failed,
        DomainDownloadState::ReroutedToBitTorrent => DownloadState::ReroutedToBitTorrent,
    }
}

pub fn from_domain_external_ids(ids: &DomainExternalIds) -> ExternalIds {
    ExternalIds {
        tmdb: ids.tmdb,
        imdb: ids.imdb.clone(),
        tvdb: ids.tvdb,
        anidb: ids.anidb,
        anilist: ids.anilist,
        mal: ids.mal,
        jellyfin: ids.jellyfin.clone(),
    }
}

pub fn from_domain_episode(ep: &Episode) -> EpisodeSummary {
    EpisodeSummary {
        episode_id: ep.id.clone(),
        season_number: ep.season_number,
        episode_number: ep.episode_number,
        absolute_number: ep.absolute_number,
        name: ep.name.clone(),
        air_date: ep.air_date.map(|d| d.format("%Y-%m-%d").to_string()),
        monitored: ep.monitored,
        canon_status: from_domain_canon(ep.canon_status),
    }
}

pub fn from_domain_media_file(file: &MediaFile, title_id: String) -> MediaFileSummary {
    let mut audio_languages: Vec<String> = file
        .probe
        .audio_streams
        .iter()
        .filter_map(|s| s.language.clone())
        .collect();
    audio_languages.sort();
    audio_languages.dedup();
    MediaFileSummary {
        media_file_id: file.id.clone(),
        title_id,
        path: file.path.clone(),
        size_bytes: file.size_bytes,
        crc32: file.crc32,
        jellyfin_item_id: file.jellyfin_item_id.clone(),
        audio_languages,
    }
}

pub fn from_domain_subtitle(sub: &SubtitleFile) -> SubtitleSummary {
    SubtitleSummary {
        subtitle_id: sub.id.clone(),
        media_file_id: sub.media_file_id.clone(),
        language: sub.language.clone(),
        path: sub.path.clone(),
        source: sub.source.clone(),
        verified: sub.verified,
        synced: sub.synced,
    }
}

pub fn from_domain_decision(decision: &PolicyDecision) -> PolicyDecisionSummary {
    PolicyDecisionSummary {
        accepted: decision.accepted,
        total_score: decision.total_score,
        matched_rules: decision
            .matched_rules
            .iter()
            .map(from_domain_rule_score)
            .collect(),
        rejections: decision.rejections.clone(),
    }
}

pub fn from_domain_rule_score(score: &DomainRuleScore) -> RuleScore {
    RuleScore {
        rule_name: score.rule_name.clone(),
        score: score.score,
    }
}

pub fn from_domain_health_issue(issue: DomainHealthIssue) -> HealthIssue {
    HealthIssue {
        component: issue.component,
        severity: match issue.severity {
            DomainHealthSeverity::Ok => HealthSeverity::Ok,
            DomainHealthSeverity::Warning => HealthSeverity::Warning,
            DomainHealthSeverity::Error => HealthSeverity::Error,
        },
        cause: issue.cause,
        retry_after: issue
            .retry_after
            .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
    }
}

pub fn parse_external_ids_from_title_id(title_id: &str) -> Option<DomainExternalIds> {
    let (prefix, val) = title_id.split_once(':')?;
    let mut ids = DomainExternalIds::default();
    match prefix {
        "tmdb" => ids.tmdb = val.parse().ok(),
        "tvdb" => ids.tvdb = val.parse().ok(),
        "anidb" => ids.anidb = val.parse().ok(),
        "anilist" => ids.anilist = val.parse().ok(),
        "mal" => ids.mal = val.parse().ok(),
        "imdb" => ids.imdb = Some(val.to_owned()),
        _ => return None,
    }
    if ids == DomainExternalIds::default() {
        None
    } else {
        Some(ids)
    }
}

pub fn external_match_title_id(name: &str, year: Option<u16>, ids: &DomainExternalIds) -> String {
    if let Some(tmdb) = ids.tmdb {
        format!("tmdb:{tmdb}")
    } else if let Some(tvdb) = ids.tvdb {
        format!("tvdb:{tvdb}")
    } else if let Some(anidb) = ids.anidb {
        format!("anidb:{anidb}")
    } else if let Some(anilist) = ids.anilist {
        format!("anilist:{anilist}")
    } else if let Some(mal) = ids.mal {
        format!("mal:{mal}")
    } else if let Some(imdb) = ids.imdb.as_deref().filter(|s| !s.is_empty()) {
        format!("imdb:{imdb}")
    } else {
        let slug = slugify(name);
        match year {
            Some(y) => format!("meta:{slug}-{y}"),
            None => format!("meta:{slug}"),
        }
    }
}

pub fn external_ids_overlap(a: &DomainExternalIds, b: &DomainExternalIds) -> bool {
    (a.tmdb.is_some() && a.tmdb == b.tmdb)
        || (a.tvdb.is_some() && a.tvdb == b.tvdb)
        || (a.anidb.is_some() && a.anidb == b.anidb)
        || (a.anilist.is_some() && a.anilist == b.anilist)
        || (a.mal.is_some() && a.mal == b.mal)
        || (a.imdb.is_some()
            && b.imdb.is_some()
            && a.imdb
                .as_deref()
                .zip(b.imdb.as_deref())
                .is_some_and(|(x, y)| x.eq_ignore_ascii_case(y)))
}

pub fn slugify(input: &str) -> String {
    let slug: String = input
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "query".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub async fn enrich_from_metadata_router(
    router: &MetadataRouter,
    title_id: &str,
    kind: DomainMediaKind,
) -> Option<TitleMetadata> {
    let ids = parse_external_ids_from_title_id(title_id)?;
    if kind == DomainMediaKind::Anime {
        router
            .fetch_anime_resolved(&ids, None)
            .await
            .ok()
            .map(|resolved| resolved.title)
    } else {
        rustarrr_domain::MetadataSource::fetch_title(router, &ids, kind)
            .await
            .ok()
    }
}
