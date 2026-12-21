use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use rustarrr_domain::{
    AudioStreamInfo, CanonStatus as DomainCanonStatus, DownloadProtocol as DomainProtocol,
    DownloadState as DomainDownloadState, Episode, EpisodeMetadata, ExtensionError,
    ExternalIds as DomainExternalIds, HealthIssue as DomainHealthIssue,
    HealthSeverity as DomainHealthSeverity, Indexer, IndexerQuery, IndexerRelease, MediaFile,
    MediaKind as DomainMediaKind, MediaProbeSummary, ParsedRelease, PolicyDecision, QualitySource,
    ReleaseType, Resolution, RuleScore as DomainRuleScore, Season, SubtitleFile, Title,
    TitleMetadata,
};
use rustarrr_download::PayloadExpectation;
use rustarrr_indexers::{
    BackoffPolicy, CardigannIndexer, CardigannOptions, DefinitionLoader, IndexerManager,
    KnabenConfig, KnabenIndexer, SubsPleaseConfig, SubsPleaseIndexer, TorznabConfig,
    TorznabIndexer,
};
use rustarrr_meta::{MetadataRouter, evaluate_aired_guard};
use rustarrr_parse::parse_release;
use rustarrr_policy::{
    AppDialect, ExistingRelease, MultiSeasonPolicy, NATIVE_SEADEX_ANIME_REGO, NATIVE_TRASH_REGO,
    NativeQualityProfile, PlaysCachePolicy, ProperUpgradePolicy,
    QualityProfile as PolicyQualityProfile, QualityProfileItem, RegoModuleSource,
    ReleaseEvaluationInput, ScoringEngine, ScoringMode, native_anime_profile, native_media_profile,
    native_seadex_anime_pack, native_trash_pack,
};
use rustarrr_store::{
    HistoryEntryRecord, IndexerRecord, MediaFileRecord, MediaTarget, ProfileRecord, RulePackRecord,
};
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

pub struct IndexerRuntime {
    pub manager: IndexerManager,
    pub definition_loader: Option<DefinitionLoader>,
    pub default_timeout: Duration,
}

impl IndexerRuntime {
    pub fn new(default_timeout: Duration, definition_loader: Option<DefinitionLoader>) -> Self {
        Self {
            manager: IndexerManager::new(BackoffPolicy::default(), default_timeout),
            definition_loader,
            default_timeout,
        }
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

pub const TRUSTED_ANIME_WEB_SOURCE_REGO: &str = r#"package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

source_overrides contains "web_dl" if {
    input.release.source == "unknown"
    h.is_known_web_anime_group
}
"#;

pub fn resolve_builtin_policy_source(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "builtin:native_trash" | "native_trash" => Some(NATIVE_TRASH_REGO),
        "builtin:native_seadex_anime" | "native_seadex_anime" => Some(NATIVE_SEADEX_ANIME_REGO),
        _ => None,
    }
}

pub fn native_trash_pack_record() -> RulePackRecord {
    let pack = native_trash_pack();
    RulePackRecord {
        id: pack.id,
        name: pack.name,
        version: pack.version,
        enabled: true,
        rego_source: pack.rego_source,
        updated_at: Utc::now(),
    }
}

pub fn native_seadex_anime_pack_record() -> RulePackRecord {
    let pack = native_seadex_anime_pack();
    RulePackRecord {
        id: pack.id,
        name: pack.name,
        version: pack.version,
        enabled: true,
        rego_source: pack.rego_source,
        updated_at: Utc::now(),
    }
}

pub fn default_native_rule_packs() -> Vec<RulePackRecord> {
    vec![
        native_trash_pack_record(),
        native_seadex_anime_pack_record(),
    ]
}

pub fn default_native_media_profile_record() -> ProfileRecord {
    let native = native_media_profile();
    ProfileRecord {
        id: "native-media".to_owned(),
        name: native.profile.name.clone(),
        kind: DomainMediaKind::Movie,
        cutoff_score: native.profile.cutoff_format_score,
        upgrade_allowed: native.profile.upgrade_allowed,
        required_subtitle_languages: vec!["en".to_owned()],
        config: json!({
            "cutoff": "",
            "min_format_score": native.profile.min_format_score,
            "cutoff_format_score": native.profile.cutoff_format_score,
            "min_upgrade_format_score": native.profile.min_upgrade_format_score,
            "native_profile": native,
        }),
    }
}

pub fn default_native_anime_profile_record() -> ProfileRecord {
    let native = native_anime_profile();
    ProfileRecord {
        id: "native-anime".to_owned(),
        name: native.profile.name.clone(),
        kind: DomainMediaKind::Anime,
        cutoff_score: native.profile.cutoff_format_score,
        upgrade_allowed: native.profile.upgrade_allowed,
        required_subtitle_languages: vec!["en".to_owned()],
        config: json!({
            "cutoff": native.profile.cutoff_name.clone().unwrap_or_else(|| "Bluray-1080p".to_owned()),
            "min_format_score": native.profile.min_format_score,
            "cutoff_format_score": native.profile.cutoff_format_score,
            "min_upgrade_format_score": native.profile.min_upgrade_format_score,
            "native_profile": native,
        }),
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

pub fn build_unified_scoring_engine(packs: &[RulePackRecord]) -> Result<ScoringEngine, String> {
    let mut modules: Vec<RegoModuleSource> = packs
        .iter()
        .filter(|pack| {
            pack.enabled
                && policy_kind_from_record(pack) == PolicyKind::Scoring
                && !pack.id.starts_with("imported_radarr_")
                && !pack.id.starts_with("imported_sonarr_")
        })
        .map(|pack| RegoModuleSource {
            id: format!("pack_{}.rego", pack.id),
            content: pack.rego_source.clone(),
        })
        .collect();
    modules.push(RegoModuleSource {
        id: "builtin_trusted_anime_web_source.rego".to_owned(),
        content: TRUSTED_ANIME_WEB_SOURCE_REGO.to_owned(),
    });
    ScoringEngine::from_rego_modules(modules).map_err(|err| err.to_string())
}

pub fn build_scoring_engine(
    dialect: AppDialect,
    packs: &[RulePackRecord],
) -> Result<ScoringEngine, String> {
    let excluded_prefix = match dialect {
        AppDialect::Radarr => "imported_sonarr_",
        AppDialect::Sonarr => "imported_radarr_",
    };
    let mut modules: Vec<RegoModuleSource> = packs
        .iter()
        .filter(|pack| {
            pack.enabled
                && policy_kind_from_record(pack) == PolicyKind::Scoring
                && !pack.id.starts_with(excluded_prefix)
        })
        .map(|pack| RegoModuleSource {
            id: format!("pack_{}.rego", pack.id),
            content: pack.rego_source.clone(),
        })
        .collect();
    modules.push(RegoModuleSource {
        id: "builtin_trusted_anime_web_source.rego".to_owned(),
        content: TRUSTED_ANIME_WEB_SOURCE_REGO.to_owned(),
    });
    ScoringEngine::from_rego_modules(modules).map_err(|err| err.to_string())
}

pub fn build_scoring_engine_for_profile(
    profile: &EffectiveQualityProfile,
    kind: DomainMediaKind,
    packs: &[RulePackRecord],
) -> Result<ScoringEngine, String> {
    let has_legacy_imported = packs.iter().any(|pack| {
        pack.enabled
            && (pack.id.starts_with("imported_radarr_") || pack.id.starts_with("imported_sonarr_"))
    });
    if !has_legacy_imported || profile.is_native() {
        let mut modules: Vec<RegoModuleSource> = packs
            .iter()
            .filter(|pack| {
                pack.enabled
                    && policy_kind_from_record(pack) == PolicyKind::Scoring
                    && !pack.id.starts_with("imported_radarr_")
                    && !pack.id.starts_with("imported_sonarr_")
            })
            .map(|pack| RegoModuleSource {
                id: format!("pack_{}.rego", pack.id),
                content: pack.rego_source.clone(),
            })
            .collect();
        if !modules.is_empty() || !has_legacy_imported {
            modules.push(RegoModuleSource {
                id: "builtin_trusted_anime_web_source.rego".to_owned(),
                content: TRUSTED_ANIME_WEB_SOURCE_REGO.to_owned(),
            });
            return ScoringEngine::from_rego_modules(modules).map_err(|err| err.to_string());
        }
    }
    let dialect = match kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };
    build_scoring_engine(dialect, packs)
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

fn overlay_profile_record_fields(
    profile: &mut PolicyQualityProfile,
    record: &ProfileRecord,
    dialect: AppDialect,
) {
    profile.name = record.name.clone();
    profile.upgrade_allowed = record.upgrade_allowed;
    if let Some(raw_cutoff) = record.config.get("cutoff_name").and_then(Value::as_str) {
        let trimmed = raw_cutoff.trim();
        profile.cutoff_name =
            (!trimmed.is_empty()).then(|| normalize_cutoff_name(trimmed, dialect));
    }
    if let Some(min_score) = record
        .config
        .get("min_format_score")
        .or_else(|| record.config.get("min_custom_format_score"))
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
    {
        profile.min_format_score = min_score;
    }
    if let Some(cutoff_score) = record
        .config
        .get("cutoff_format_score")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
    {
        profile.cutoff_format_score = cutoff_score;
    }
}

pub fn profile_record_to_policy_profile(
    record: &ProfileRecord,
    kind: DomainMediaKind,
) -> PolicyQualityProfile {
    let dialect = match kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };

    if let Some(raw_profile) = record.config.get("policy_profile")
        && let Ok(mut parsed) = serde_json::from_value::<PolicyQualityProfile>(raw_profile.clone())
    {
        overlay_profile_record_fields(&mut parsed, record, dialect);
        return parsed;
    }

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

#[derive(Clone, Debug)]
pub enum EffectiveQualityProfile {
    Legacy(PolicyQualityProfile),
    Native(NativeQualityProfile),
}

impl EffectiveQualityProfile {
    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    pub fn policy_profile(&self) -> &PolicyQualityProfile {
        match self {
            Self::Legacy(p) => p,
            Self::Native(n) => &n.profile,
        }
    }

    pub fn evaluate(
        &self,
        engine: &ScoringEngine,
        input: &ReleaseEvaluationInput,
    ) -> Result<PolicyDecision, String> {
        match self {
            Self::Legacy(profile) => engine.evaluate(profile, input).map_err(|e| e.to_string()),
            Self::Native(profile) => engine
                .evaluate_native(profile, input)
                .map_err(|e| e.to_string()),
        }
    }

    pub fn evaluate_with_quality(
        &self,
        engine: &ScoringEngine,
        input: &ReleaseEvaluationInput,
    ) -> Result<(PolicyDecision, String), String> {
        match self {
            Self::Legacy(profile) => engine
                .evaluate_with_quality(profile, input)
                .map_err(|e| e.to_string()),
            Self::Native(profile) => engine
                .evaluate_native_with_quality(profile, input)
                .map_err(|e| e.to_string()),
        }
    }

    pub fn effective_quality_name(&self, input: &ReleaseEvaluationInput) -> String {
        match self {
            Self::Legacy(_) => input.effective_quality_name(),
            Self::Native(_) => input.effective_native_quality_name(),
        }
    }
}

pub fn profile_record_to_effective_profile(
    record: &ProfileRecord,
    kind: DomainMediaKind,
) -> EffectiveQualityProfile {
    if let Some(raw_native) = record.config.get("native_profile")
        && let Ok(mut parsed) = serde_json::from_value::<NativeQualityProfile>(raw_native.clone())
    {
        overlay_profile_record_fields(&mut parsed.profile, record, AppDialect::Radarr);
        return EffectiveQualityProfile::Native(parsed);
    }

    let has_native_fields = record.config.get("scoring_mode").is_some()
        || record.config.get("proper_upgrade_policy").is_some()
        || record.config.get("multi_season_policy").is_some()
        || record.config.get("quality_weights").is_some();

    if has_native_fields {
        let base = profile_record_to_policy_profile(record, kind);
        let scoring_mode = record
            .config
            .get("scoring_mode")
            .and_then(|v| serde_json::from_value::<ScoringMode>(v.clone()).ok())
            .unwrap_or(ScoringMode::NativeAttributeWeighted);
        let proper_upgrade_policy = record
            .config
            .get("proper_upgrade_policy")
            .and_then(|v| serde_json::from_value::<ProperUpgradePolicy>(v.clone()).ok())
            .or_else(|| Some(ProperUpgradePolicy::default_for_mode(scoring_mode)));
        let multi_season_policy = record
            .config
            .get("multi_season_policy")
            .and_then(|v| serde_json::from_value::<MultiSeasonPolicy>(v.clone()).ok())
            .unwrap_or(MultiSeasonPolicy::AllContainedWanted);
        let quality_weights = record
            .config
            .get("quality_weights")
            .and_then(|v| serde_json::from_value::<BTreeMap<String, i32>>(v.clone()).ok())
            .unwrap_or_default();
        return EffectiveQualityProfile::Native(NativeQualityProfile {
            profile: base,
            scoring_mode,
            proper_upgrade_policy,
            multi_season_policy,
            quality_weights,
        });
    }

    if let Some(raw_profile) = record.config.get("policy_profile")
        && let Ok(mut parsed) = serde_json::from_value::<PolicyQualityProfile>(raw_profile.clone())
    {
        let dialect = match kind {
            DomainMediaKind::Movie => AppDialect::Radarr,
            DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
        };
        overlay_profile_record_fields(&mut parsed, record, dialect);
        return EffectiveQualityProfile::Legacy(parsed);
    }

    EffectiveQualityProfile::Native(NativeQualityProfile {
        profile: profile_record_to_policy_profile(record, kind),
        scoring_mode: ScoringMode::QualityFirst,
        proper_upgrade_policy: Some(ProperUpgradePolicy::SameGroupOrHigherScore),
        multi_season_policy: MultiSeasonPolicy::AllContainedWanted,
        quality_weights: BTreeMap::new(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DerivedExistingRelease {
    pub existing: ExistingRelease,
    pub release_group: Option<String>,
    pub used_mediaprobe: bool,
    pub parsed: ParsedRelease,
}

pub fn probe_has_ground_truth(probe: &MediaProbeSummary) -> bool {
    probe.width.is_some()
        || probe.height.is_some()
        || probe.video_codec.is_some()
        || probe.hdr_format.is_some()
        || !probe.audio_streams.is_empty()
        || !probe.subtitle_streams.is_empty()
}

pub fn resolution_from_dimensions(width: Option<u32>, height: Option<u32>) -> Resolution {
    let w = width.unwrap_or(0);
    let h = height.unwrap_or(0);
    if w == 0 && h == 0 {
        Resolution::Unknown
    } else if h >= 1600 || w >= 3200 {
        Resolution::Uhd2160
    } else if h >= 800 || w >= 1600 {
        Resolution::Fhd1080
    } else if h >= 580 || w >= 1100 {
        Resolution::Hd720
    } else if h >= 520 {
        Resolution::Sd576
    } else {
        Resolution::Sd480
    }
}

fn normalize_probe_video_codec(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "hevc" | "h265" | "h.265" | "x265" => "H.265".to_owned(),
        "h264" | "h.264" | "avc" | "x264" => "H.264".to_owned(),
        "av1" => "AV1".to_owned(),
        "vp9" => "VP9".to_owned(),
        "mpeg2" | "mpeg2video" | "mpeg-2" => "MPEG-2".to_owned(),
        other => other.to_owned(),
    }
}

fn parse_probe_hdr_tags(raw: &str) -> Vec<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let mut tags = Vec::new();
    if lower.contains("dolby vision") || lower.contains("dovi") || lower == "dv" {
        tags.push("Dolby Vision".to_owned());
    }
    if lower.contains("hdr10+") || lower.contains("hdr10plus") {
        tags.push("HDR10+".to_owned());
    } else if lower.contains("hdr10") {
        tags.push("HDR10".to_owned());
    } else if lower.contains("hdr") {
        tags.push("HDR".to_owned());
    }
    if lower.contains("hlg") {
        tags.push("HLG".to_owned());
    }
    tags
}

fn normalize_probe_audio_codec(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("truehd") {
        "TrueHD".to_owned()
    } else if lower.contains("dts-hd ma")
        || lower.contains("dts_hd_ma")
        || lower.contains("dtshdma")
    {
        "DTS-HD MA".to_owned()
    } else if lower.contains("dts-hd") || lower.contains("dts_hd") || lower.contains("dtshd") {
        "DTS-HD".to_owned()
    } else if lower.contains("dts") {
        "DTS".to_owned()
    } else if lower.contains("eac3") || lower.contains("e-ac-3") || lower.contains("ec-3") {
        "EAC3".to_owned()
    } else if lower.contains("ac3") || lower.contains("ac-3") {
        "AC3".to_owned()
    } else if lower.contains("flac") {
        "FLAC".to_owned()
    } else if lower.contains("opus") {
        "Opus".to_owned()
    } else if lower.contains("pcm") {
        "PCM".to_owned()
    } else if lower.contains("aac") {
        "AAC".to_owned()
    } else if lower.contains("mp3") {
        "MP3".to_owned()
    } else {
        raw.trim().to_owned()
    }
}

fn audio_codec_rank(codec: &str) -> u8 {
    match normalize_probe_audio_codec(codec).as_str() {
        "TrueHD" => 10,
        "DTS-HD MA" => 9,
        "DTS-HD" => 8,
        "FLAC" | "PCM" => 7,
        "EAC3" => 6,
        "DTS" => 5,
        "AC3" => 4,
        "Opus" => 3,
        "AAC" => 2,
        "MP3" => 1,
        _ => 0,
    }
}

fn select_best_audio_stream(streams: &[AudioStreamInfo]) -> Option<&AudioStreamInfo> {
    streams.iter().max_by_key(|s| {
        let atmos = u8::from(s.codec.to_ascii_lowercase().contains("atmos"));
        (audio_codec_rank(&s.codec), atmos, s.channels.unwrap_or(0))
    })
}

fn normalize_probe_channels(
    channels: Option<u8>,
    codec: &str,
    filename_channels: Option<&str>,
) -> Option<String> {
    let base = match channels {
        Some(ch) if ch >= 8 => Some("7.1"),
        Some(ch) if ch >= 6 => Some("5.1"),
        Some(2) => Some("2.0"),
        Some(1) => Some("1.0"),
        _ => None,
    };
    let atmos = codec.to_ascii_lowercase().contains("atmos")
        || filename_channels.is_some_and(|c| c.to_ascii_lowercase().contains("atmos"));
    match (base, atmos) {
        (Some(ch), true) => Some(format!("{ch} Atmos")),
        (Some(ch), false) => Some(ch.to_owned()),
        (None, true) => Some("Atmos".to_owned()),
        (None, false) => None,
    }
}

fn normalize_probe_language_name(raw: &str) -> Option<String> {
    let code = raw.trim().to_ascii_lowercase();
    if code.is_empty() || code == "und" || code == "unknown" {
        return None;
    }
    let mapped = match code.as_str() {
        "en" | "eng" | "english" => "English",
        "ja" | "jpn" | "japanese" => "Japanese",
        "th" | "tha" | "thai" => "Thai",
        "fr" | "fra" | "fre" | "french" => "French",
        "de" | "deu" | "ger" | "german" => "German",
        "es" | "spa" | "spanish" => "Spanish",
        "it" | "ita" | "italian" => "Italian",
        "ko" | "kor" | "korean" => "Korean",
        "zh" | "zho" | "chi" | "chinese" => "Chinese",
        "pt" | "por" | "portuguese" => "Portuguese",
        "ru" | "rus" | "russian" => "Russian",
        _ => return Some(raw.trim().to_owned()),
    };
    Some(mapped.to_owned())
}

fn extract_embedded_subtitle_languages(probe: &MediaProbeSummary) -> Vec<String> {
    let mut langs: Vec<String> = probe
        .subtitle_streams
        .iter()
        .filter(|s| !s.forced)
        .filter_map(|s| {
            s.language
                .as_deref()
                .and_then(normalize_probe_language_name)
        })
        .collect();
    langs.sort();
    langs.dedup();
    langs
}

fn infer_source_from_probe(
    media_file: &MediaFile,
    resolution: Resolution,
    audio_codec: Option<&str>,
) -> QualitySource {
    let is_lossless_bd_audio = matches!(audio_codec, Some("TrueHD" | "DTS-HD MA" | "DTS-HD"));
    let bitrate_mbps = media_file.probe.duration_secs.and_then(|secs| {
        (secs >= 60 && media_file.size_bytes > 0)
            .then(|| (media_file.size_bytes as f64 * 8.0) / (secs as f64 * 1_000_000.0))
    });
    if is_lossless_bd_audio {
        let remux_threshold = match resolution {
            Resolution::Uhd2160 => 45.0,
            _ => 25.0,
        };
        if bitrate_mbps.is_some_and(|mbps| mbps >= remux_threshold) {
            return QualitySource::BlurayRaw;
        }
        return QualitySource::Bluray;
    }
    QualitySource::Unknown
}

fn clean_history_source_title(raw: &str) -> Option<&str> {
    let trimmed = raw
        .trim()
        .strip_prefix("Imported ")
        .unwrap_or(raw.trim())
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        Path::new(trimmed)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    } else {
        Some(trimmed)
    }
}

pub fn recorded_release_title_for_media_file<'a>(
    mf: &MediaFileRecord,
    history: &'a [HistoryEntryRecord],
) -> Option<&'a str> {
    if let Some(title) = history
        .iter()
        .filter(|entry| {
            entry
                .payload
                .get("media_file_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == mf.file.id)
        })
        .max_by_key(|entry| entry.occurred_at)
        .and_then(|entry| entry.source_title.as_deref())
        .and_then(clean_history_source_title)
    {
        return Some(title);
    }

    let event_rank = |event_type: &str| -> Option<u8> {
        let lower = event_type.to_ascii_lowercase();
        if lower == "library.imported" || lower == "downloadfolderimported" {
            Some(2)
        } else if lower == "grabbed" || lower == "download.grabbed" {
            Some(1)
        } else {
            None
        }
    };

    history
        .iter()
        .filter_map(|entry| {
            let rank = event_rank(&entry.event_type)?;
            let scope_matches = match mf.episode_id.as_deref() {
                Some(ep_id) => entry.episode_id.as_deref() == Some(ep_id),
                None => entry.title_id.as_deref() == mf.title_id.as_deref(),
            };
            if !scope_matches {
                return None;
            }
            let title = entry
                .source_title
                .as_deref()
                .and_then(clean_history_source_title)?;
            Some(((rank, entry.occurred_at), title))
        })
        .max_by_key(|(key, _)| *key)
        .map(|(_, title)| title)
}

fn filename_for_parse<'a>(
    media_file: &'a MediaFile,
    recorded_release_title: Option<&'a str>,
) -> &'a str {
    if let Some(title) = recorded_release_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return title;
    }
    Path::new(&media_file.path)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&media_file.path)
}

pub fn derive_existing_release(
    engine: &ScoringEngine,
    profile: &EffectiveQualityProfile,
    kind: DomainMediaKind,
    media_file: &MediaFile,
    original_language: Option<&str>,
    recorded_release_title: Option<&str>,
) -> Result<DerivedExistingRelease, String> {
    derive_existing_release_inner(
        engine,
        profile,
        kind,
        media_file,
        original_language,
        recorded_release_title,
        true,
    )
}

pub fn derive_existing_release_filename_only(
    engine: &ScoringEngine,
    profile: &EffectiveQualityProfile,
    kind: DomainMediaKind,
    media_file: &MediaFile,
    original_language: Option<&str>,
    recorded_release_title: Option<&str>,
) -> Result<DerivedExistingRelease, String> {
    derive_existing_release_inner(
        engine,
        profile,
        kind,
        media_file,
        original_language,
        recorded_release_title,
        false,
    )
}

fn derive_existing_release_inner(
    engine: &ScoringEngine,
    profile: &EffectiveQualityProfile,
    kind: DomainMediaKind,
    media_file: &MediaFile,
    original_language: Option<&str>,
    recorded_release_title: Option<&str>,
    use_probe: bool,
) -> Result<DerivedExistingRelease, String> {
    let parse_source = filename_for_parse(media_file, recorded_release_title);
    let mut parsed = parse_release(parse_source, kind);
    let used_mediaprobe = use_probe && probe_has_ground_truth(&media_file.probe);
    let embedded_subtitle_languages = if used_mediaprobe {
        extract_embedded_subtitle_languages(&media_file.probe)
    } else {
        Vec::new()
    };

    if used_mediaprobe {
        let probed_res =
            resolution_from_dimensions(media_file.probe.width, media_file.probe.height);
        if probed_res != Resolution::Unknown {
            parsed.quality.resolution = probed_res;
        }
        if let Some(ref codec) = media_file.probe.video_codec {
            parsed.video_codec = Some(normalize_probe_video_codec(codec));
        }
        if let Some(ref hdr) = media_file.probe.hdr_format {
            parsed.hdr = parse_probe_hdr_tags(hdr);
        } else if media_file.probe.video_codec.is_some()
            || media_file.probe.width.is_some()
            || media_file.probe.height.is_some()
        {
            parsed.hdr.clear();
        }
        if let Some(best_audio) = select_best_audio_stream(&media_file.probe.audio_streams) {
            let norm_codec = normalize_probe_audio_codec(&best_audio.codec);
            let prev_channels = parsed.audio_channels.clone();
            parsed.audio_channels = normalize_probe_channels(
                best_audio.channels,
                &best_audio.codec,
                prev_channels.as_deref(),
            );
            parsed.audio_codec = Some(norm_codec);
        }
        let mut probed_audio_langs: Vec<String> = media_file
            .probe
            .audio_streams
            .iter()
            .filter_map(|s| {
                s.language
                    .as_deref()
                    .and_then(normalize_probe_language_name)
            })
            .collect();
        probed_audio_langs.sort();
        probed_audio_langs.dedup();
        if !probed_audio_langs.is_empty() {
            parsed.languages = probed_audio_langs;
        }
        if parsed.quality.source == QualitySource::Unknown
            && parsed.quality.resolution != Resolution::Unknown
        {
            parsed.quality.source = infer_source_from_probe(
                media_file,
                parsed.quality.resolution,
                parsed.audio_codec.as_deref(),
            );
        }
    }

    let dialect = match kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };
    let mut eval_input = ReleaseEvaluationInput::new(dialect, parsed.clone());
    eval_input.size_bytes = Some(media_file.size_bytes);
    eval_input.original_language = original_language.map(str::to_owned);
    eval_input.assume_original_language_if_unknown = true;
    eval_input.embedded_subtitle_languages = embedded_subtitle_languages.clone();

    let (decision, quality_name) = profile.evaluate_with_quality(engine, &eval_input)?;
    let existing = ExistingRelease {
        quality_name,
        cf_score: decision.total_score,
        proper: parsed.quality.proper,
        repack: parsed.quality.repack,
        real: parsed.quality.real,
        embedded_subtitle_languages,
    };
    let release_group = parsed.release_group.clone();

    Ok(DerivedExistingRelease {
        existing,
        release_group,
        used_mediaprobe,
        parsed,
    })
}

pub fn select_existing_media_file_for_release<'a>(
    title_kind: DomainMediaKind,
    parsed: &ParsedRelease,
    target: &MediaTarget,
    episodes: &[Episode],
    media_files: &'a [MediaFileRecord],
) -> Option<&'a MediaFileRecord> {
    if media_files.is_empty() {
        return None;
    }
    match title_kind {
        DomainMediaKind::Movie => media_files
            .iter()
            .filter(|rec| rec.episode_id.is_none())
            .max_by_key(|rec| rec.file.imported_at)
            .or_else(|| media_files.iter().max_by_key(|rec| rec.file.imported_at)),
        DomainMediaKind::Series | DomainMediaKind::Anime => {
            if let MediaTarget::Episode { id } = target {
                return media_files
                    .iter()
                    .filter(|rec| rec.episode_id.as_deref() == Some(id.as_str()))
                    .max_by_key(|rec| rec.file.imported_at);
            }
            let by_ep: HashMap<&str, &MediaFileRecord> = media_files
                .iter()
                .filter_map(|rec| rec.episode_id.as_deref().map(|eid| (eid, rec)))
                .collect();
            match parsed.release_type {
                ReleaseType::SingleEpisode => {
                    let matched_ep = if let (Some(season), Some(&ep_num)) =
                        (parsed.season, parsed.episodes.first())
                    {
                        episodes
                            .iter()
                            .find(|e| e.season_number == season && e.episode_number == ep_num)
                    } else if let Some(&abs) = parsed.absolute_episodes.first() {
                        episodes.iter().find(|e| e.absolute_number == Some(abs))
                    } else {
                        None
                    };
                    matched_ep.and_then(|ep| by_ep.get(ep.id.as_str()).copied())
                }
                ReleaseType::MultiEpisode => {
                    let mut matched_files = Vec::new();
                    if let Some(season) = parsed.season
                        && !parsed.episodes.is_empty()
                    {
                        for &ep_num in &parsed.episodes {
                            let ep = episodes.iter().find(|e| {
                                e.season_number == season && e.episode_number == ep_num
                            })?;
                            let &mf = by_ep.get(ep.id.as_str())?;
                            matched_files.push(mf);
                        }
                    } else if !parsed.absolute_episodes.is_empty() {
                        for &abs in &parsed.absolute_episodes {
                            let ep = episodes.iter().find(|e| e.absolute_number == Some(abs))?;
                            let &mf = by_ep.get(ep.id.as_str())?;
                            matched_files.push(mf);
                        }
                    }
                    matched_files
                        .into_iter()
                        .min_by_key(|rec| rec.file.size_bytes)
                }
                ReleaseType::SeasonPack => {
                    let pack_seasons: Vec<u32> = if !parsed.seasons.is_empty() {
                        parsed.seasons.clone()
                    } else {
                        parsed.season.into_iter().collect()
                    };
                    if pack_seasons.is_empty() {
                        return None;
                    }
                    let target_eps: Vec<&Episode> = episodes
                        .iter()
                        .filter(|e| e.monitored && pack_seasons.contains(&e.season_number))
                        .collect();
                    if target_eps.is_empty() {
                        return None;
                    }
                    let mut owned = Vec::with_capacity(target_eps.len());
                    for ep in target_eps {
                        let &mf = by_ep.get(ep.id.as_str())?;
                        owned.push(mf);
                    }
                    owned.into_iter().min_by_key(|rec| rec.file.size_bytes)
                }
                ReleaseType::Movie | ReleaseType::Unknown => None,
            }
        }
    }
}

pub fn compute_wanted_seasons(
    seasons: &[Season],
    episodes: &[Episode],
    media_files: &[MediaFileRecord],
    explicit_season: Option<u32>,
) -> Vec<u32> {
    if let Some(season_num) = explicit_season {
        return vec![season_num];
    }
    let owned_ep_ids: HashSet<&str> = media_files
        .iter()
        .filter_map(|mf| mf.episode_id.as_deref())
        .collect();

    let mut missing_seasons: BTreeSet<u32> = BTreeSet::new();
    let mut monitored_seasons: BTreeSet<u32> = BTreeSet::new();
    let mut seasons_with_episodes: HashSet<u32> = HashSet::new();

    for ep in episodes {
        if ep.season_number == 0 {
            continue;
        }
        seasons_with_episodes.insert(ep.season_number);
        if ep.monitored {
            monitored_seasons.insert(ep.season_number);
            if !owned_ep_ids.contains(ep.id.as_str()) {
                missing_seasons.insert(ep.season_number);
            }
        }
    }

    for season in seasons {
        if season.season_number == 0 || !season.monitored {
            continue;
        }
        monitored_seasons.insert(season.season_number);
        if !seasons_with_episodes.contains(&season.season_number) {
            missing_seasons.insert(season.season_number);
        }
    }

    if !missing_seasons.is_empty() {
        missing_seasons.into_iter().collect()
    } else {
        monitored_seasons.into_iter().collect()
    }
}

pub fn payload_expectation_for_release(
    kind: DomainMediaKind,
    parsed: &ParsedRelease,
    episodes: &[Episode],
    target: &MediaTarget,
    now: DateTime<Utc>,
) -> PayloadExpectation {
    if kind == DomainMediaKind::Movie {
        return PayloadExpectation::SingleMedia;
    }
    match parsed.release_type {
        ReleaseType::SeasonPack => {
            let pack_seasons: Vec<u32> = if !parsed.seasons.is_empty() {
                parsed.seasons.clone()
            } else {
                parsed.season.into_iter().collect()
            };
            let today = now.date_naive();
            let matching_eps: Vec<&Episode> = episodes
                .iter()
                .filter(|ep| {
                    if pack_seasons.is_empty() {
                        ep.season_number > 0
                    } else {
                        pack_seasons.contains(&ep.season_number)
                    }
                })
                .collect();
            let aired_count = matching_eps
                .iter()
                .filter(|ep| ep.air_date.is_none_or(|d| d <= today))
                .count();
            let min_episodes = if aired_count > 0 {
                aired_count
            } else if !matching_eps.is_empty() {
                matching_eps.len()
            } else {
                2
            };
            PayloadExpectation::SeasonPack { min_episodes }
        }
        ReleaseType::SingleEpisode => PayloadExpectation::SingleMedia,
        ReleaseType::MultiEpisode => PayloadExpectation::AnyVideo,
        ReleaseType::Movie => PayloadExpectation::SingleMedia,
        ReleaseType::Unknown => match target {
            MediaTarget::Episode { .. } => PayloadExpectation::SingleMedia,
            MediaTarget::Title { .. } => PayloadExpectation::AnyVideo,
        },
    }
}

pub struct ReleaseEvalContext<'a> {
    pub release_title: &'a str,
    pub size_bytes: Option<u64>,
    pub original_language: Option<&'a str>,
    pub existing: Option<&'a DerivedExistingRelease>,
    pub wanted_seasons: &'a [u32],
}

pub fn evaluate_release_for_title_with_context(
    engine: &ScoringEngine,
    profile: &EffectiveQualityProfile,
    title: &Title,
    episodes: &[Episode],
    ctx: &ReleaseEvalContext<'_>,
) -> Result<(ParsedRelease, PolicyDecision), String> {
    let dialect = match title.kind {
        DomainMediaKind::Movie => AppDialect::Radarr,
        DomainMediaKind::Series | DomainMediaKind::Anime => AppDialect::Sonarr,
    };
    let parsed = parse_release(ctx.release_title, title.kind);
    let mut eval_input = ReleaseEvaluationInput::new(dialect, parsed.clone());
    eval_input.size_bytes = ctx.size_bytes;
    eval_input.original_language = ctx.original_language.map(str::to_owned);
    eval_input.assume_original_language_if_unknown = true;
    eval_input.wanted_seasons = ctx.wanted_seasons.to_vec();
    if let Some(ex) = ctx.existing {
        eval_input.existing = Some(ex.existing.clone());
        eval_input.existing_release_group = ex.release_group.clone();
    }
    let mut decision = profile.evaluate(engine, &eval_input)?;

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

pub fn evaluate_release_for_title(
    engine: &ScoringEngine,
    profile: &PolicyQualityProfile,
    title: &Title,
    episodes: &[Episode],
    release_title: &str,
    size_bytes: Option<u64>,
    original_language: Option<&str>,
) -> Result<(rustarrr_domain::ParsedRelease, PolicyDecision), String> {
    let effective = EffectiveQualityProfile::Legacy(profile.clone());
    evaluate_release_for_title_with_context(
        engine,
        &effective,
        title,
        episodes,
        &ReleaseEvalContext {
            release_title,
            size_bytes,
            original_language,
            existing: None,
            wanted_seasons: &[],
        },
    )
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
    let embedded = record
        .config
        .get("native_profile")
        .or_else(|| record.config.get("policy_profile"));
    let cutoff = record
        .config
        .get("cutoff")
        .or_else(|| record.config.get("cutoff_name"))
        .or_else(|| embedded.and_then(|p| p.get("cutoff_name")))
        .and_then(Value::as_str)
        .unwrap_or("web_dl_1080p")
        .to_owned();
    let min_custom_format_score = record
        .config
        .get("min_format_score")
        .or_else(|| record.config.get("min_custom_format_score"))
        .or_else(|| embedded.and_then(|p| p.get("min_format_score")))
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

pub fn external_match_title_id(
    kind: DomainMediaKind,
    name: &str,
    year: Option<u16>,
    ids: &DomainExternalIds,
) -> String {
    match kind {
        DomainMediaKind::Anime => {
            if let Some(anilist) = ids.anilist {
                return format!("anilist:{anilist}");
            }
            if let Some(tvdb) = ids.tvdb {
                return format!("tvdb:{tvdb}");
            }
        }
        DomainMediaKind::Series => {
            if let Some(tvdb) = ids.tvdb {
                return format!("tvdb:{tvdb}");
            }
        }
        DomainMediaKind::Movie => {
            if let Some(tmdb) = ids.tmdb {
                return format!("tmdb:{tmdb}");
            }
        }
    }
    if let Some(tmdb) = ids.tmdb {
        format!("tmdb:{tmdb}")
    } else if let Some(tvdb) = ids.tvdb {
        format!("tvdb:{tvdb}")
    } else if let Some(anilist) = ids.anilist {
        format!("anilist:{anilist}")
    } else if let Some(anidb) = ids.anidb {
        format!("anidb:{anidb}")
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
