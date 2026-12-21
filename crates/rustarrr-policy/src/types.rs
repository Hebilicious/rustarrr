use std::collections::BTreeMap;

use rustarrr_domain::{ParsedRelease, Quality, QualitySource, Resolution};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PLAYS_CACHE_CAP_BYTES: u64 = 20 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppDialect {
    Radarr,
    Sonarr,
}

impl AppDialect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Radarr => "radarr",
            Self::Sonarr => "sonarr",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityModifier {
    #[default]
    None,
    Regional,
    Screener,
    RawHd,
    BrDisk,
    Remux,
}

impl QualityModifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Regional => "regional",
            Self::Screener => "screener",
            Self::RawHd => "rawhd",
            Self::BrDisk => "brdisk",
            Self::Remux => "remux",
        }
    }

    pub fn infer_from_source(source: QualitySource) -> Self {
        match source {
            QualitySource::BlurayRaw => Self::Remux,
            QualitySource::BrDisk => Self::BrDisk,
            _ => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfSpecification {
    pub name: String,
    pub implementation: String,
    pub negate: bool,
    pub required: bool,
    pub fields: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomFormatSpec {
    pub app: AppDialect,
    pub name: String,
    pub specifications: Vec<CfSpecification>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityProfileItem {
    pub name: String,
    pub allowed: bool,
    #[serde(default)]
    pub items: Vec<QualityProfileItem>,
}

impl QualityProfileItem {
    pub fn leaf(name: impl Into<String>, allowed: bool) -> Self {
        Self {
            name: name.into(),
            allowed,
            items: Vec::new(),
        }
    }

    pub fn group(
        name: impl Into<String>,
        allowed: bool,
        members: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let items = members
            .into_iter()
            .map(|member| Self::leaf(member, allowed))
            .collect();
        Self {
            name: name.into(),
            allowed,
            items,
        }
    }
}

fn default_min_upgrade_format_score() -> i32 {
    1
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoringMode {
    #[default]
    QualityFirst,
    NativeAttributeWeighted,
    ScoreFirst,
}

impl ScoringMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::QualityFirst => "quality_first",
            Self::NativeAttributeWeighted => "native_attribute_weighted",
            Self::ScoreFirst => "score_first",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProperUpgradePolicy {
    #[default]
    LegacyAnyGroup,
    SameGroupOrHigherScore,
    HigherScoreOnly,
    Disabled,
}

impl ProperUpgradePolicy {
    pub fn default_for_mode(mode: ScoringMode) -> Self {
        match mode {
            ScoringMode::QualityFirst => Self::LegacyAnyGroup,
            ScoringMode::NativeAttributeWeighted | ScoringMode::ScoreFirst => {
                Self::SameGroupOrHigherScore
            }
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::LegacyAnyGroup => "legacy_any_group",
            Self::SameGroupOrHigherScore => "same_group_or_higher_score",
            Self::HigherScoreOnly => "higher_score_only",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiSeasonPolicy {
    #[default]
    AllContainedWanted,
    AnyWantedOverlap,
    ExactMatch,
}

impl MultiSeasonPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AllContainedWanted => "all_contained_wanted",
            Self::AnyWantedOverlap => "any_wanted_overlap",
            Self::ExactMatch => "exact_match",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityProfile {
    pub name: String,
    pub upgrade_allowed: bool,
    pub cutoff_name: Option<String>,
    pub min_format_score: i32,
    pub cutoff_format_score: i32,
    #[serde(default = "default_min_upgrade_format_score")]
    pub min_upgrade_format_score: i32,
    pub items: Vec<QualityProfileItem>,
    pub format_scores: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeQualityProfile {
    #[serde(flatten)]
    pub profile: QualityProfile,
    #[serde(default)]
    pub scoring_mode: ScoringMode,
    #[serde(default)]
    pub proper_upgrade_policy: Option<ProperUpgradePolicy>,
    #[serde(default)]
    pub multi_season_policy: MultiSeasonPolicy,
    #[serde(default)]
    pub quality_weights: BTreeMap<String, i32>,
}

impl NativeQualityProfile {
    pub fn from_legacy(profile: QualityProfile) -> Self {
        Self {
            profile,
            scoring_mode: ScoringMode::QualityFirst,
            proper_upgrade_policy: None,
            multi_season_policy: MultiSeasonPolicy::AllContainedWanted,
            quality_weights: BTreeMap::new(),
        }
    }

    pub fn native(
        name: impl Into<String>,
        items: Vec<QualityProfileItem>,
        quality_weights: BTreeMap<String, i32>,
    ) -> Self {
        Self {
            profile: QualityProfile {
                name: name.into(),
                upgrade_allowed: true,
                cutoff_name: None,
                min_format_score: 0,
                cutoff_format_score: 10_000,
                min_upgrade_format_score: 1,
                items,
                format_scores: BTreeMap::new(),
            },
            scoring_mode: ScoringMode::NativeAttributeWeighted,
            proper_upgrade_policy: Some(ProperUpgradePolicy::SameGroupOrHigherScore),
            multi_season_policy: MultiSeasonPolicy::AllContainedWanted,
            quality_weights,
        }
    }

    pub fn effective_proper_upgrade_policy(&self) -> ProperUpgradePolicy {
        self.proper_upgrade_policy
            .unwrap_or_else(|| ProperUpgradePolicy::default_for_mode(self.scoring_mode))
    }
}

impl From<QualityProfile> for NativeQualityProfile {
    fn from(profile: QualityProfile) -> Self {
        Self::from_legacy(profile)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExistingRelease {
    pub quality_name: String,
    pub cf_score: i32,
    #[serde(default)]
    pub proper: bool,
    #[serde(default)]
    pub repack: bool,
    #[serde(default)]
    pub real: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseEvaluationInput {
    pub dialect: AppDialect,
    pub release: ParsedRelease,
    pub quality_name: Option<String>,
    pub quality_modifier: Option<QualityModifier>,
    #[serde(default)]
    pub resolution_px_override: Option<u32>,
    pub size_bytes: Option<u64>,
    #[serde(default)]
    pub indexer_flags: Vec<String>,
    pub original_language: Option<String>,
    #[serde(default)]
    pub assume_original_language_if_unknown: bool,
    pub existing: Option<ExistingRelease>,
    #[serde(default)]
    pub existing_release_group: Option<String>,
    #[serde(default)]
    pub wanted_seasons: Vec<u32>,
    #[serde(default)]
    pub scoring_mode: Option<ScoringMode>,
    #[serde(default)]
    pub proper_upgrade_policy: Option<ProperUpgradePolicy>,
    #[serde(default)]
    pub multi_season_policy: Option<MultiSeasonPolicy>,
    #[serde(default)]
    pub quality_weights: BTreeMap<String, i32>,
}

impl ReleaseEvaluationInput {
    pub fn new(dialect: AppDialect, release: ParsedRelease) -> Self {
        Self {
            dialect,
            release,
            quality_name: None,
            quality_modifier: None,
            resolution_px_override: None,
            size_bytes: None,
            indexer_flags: Vec::new(),
            original_language: None,
            assume_original_language_if_unknown: false,
            existing: None,
            existing_release_group: None,
            wanted_seasons: Vec::new(),
            scoring_mode: None,
            proper_upgrade_policy: None,
            multi_season_policy: None,
            quality_weights: BTreeMap::new(),
        }
    }

    pub fn native(release: ParsedRelease) -> Self {
        Self::new(AppDialect::Radarr, release)
    }

    pub fn effective_resolution_px(&self) -> u32 {
        self.resolution_px_override
            .unwrap_or_else(|| resolution_px(self.release.quality.resolution))
    }

    pub fn effective_modifier(&self) -> QualityModifier {
        self.quality_modifier
            .unwrap_or_else(|| QualityModifier::infer_from_source(self.release.quality.source))
    }

    pub fn effective_source_name(&self) -> &'static str {
        canonical_source_name(self.release.quality.source, self.effective_modifier())
    }

    pub fn effective_quality_name(&self) -> String {
        self.quality_name.clone().unwrap_or_else(|| {
            canonical_quality_name(
                self.dialect,
                &self.release.quality,
                Some(self.effective_modifier()),
            )
        })
    }

    pub fn effective_native_quality_name(&self) -> String {
        self.quality_name.clone().unwrap_or_else(|| {
            canonical_native_quality_name(&self.release.quality, Some(self.effective_modifier()))
        })
    }

    pub fn effective_seasons(&self) -> Vec<u32> {
        if !self.release.seasons.is_empty() {
            let mut seasons = self.release.seasons.clone();
            seasons.sort_unstable();
            seasons.dedup();
            seasons
        } else {
            self.release.season.into_iter().collect()
        }
    }

    pub fn effective_languages(&self) -> Vec<String> {
        if self.release.languages.is_empty()
            && self.assume_original_language_if_unknown
            && let Some(orig) = &self.original_language
            && !orig.trim().is_empty()
            && !orig.eq_ignore_ascii_case("unknown")
        {
            return vec![orig.clone()];
        }
        self.release.languages.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePackSpec {
    pub id: String,
    pub name: String,
    pub version: String,
    pub dialect: AppDialect,
    pub custom_formats: Vec<CustomFormatSpec>,
    pub default_scores: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompiledRulePack {
    pub id: String,
    pub name: String,
    pub version: String,
    pub rego_source: String,
    pub default_scores: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayCacheEntry {
    pub id: String,
    pub size_bytes: u64,
    pub last_watched_at: i64,
    pub is_last_watched: bool,
    pub kept: bool,
    pub actively_playing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaysCacheInput {
    pub cap_bytes: u64,
    pub entries: Vec<PlayCacheEntry>,
}

impl PlaysCacheInput {
    pub fn with_default_cap(entries: Vec<PlayCacheEntry>) -> Self {
        Self {
            cap_bytes: DEFAULT_PLAYS_CACHE_CAP_BYTES,
            entries,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionPlan {
    pub total_bytes_before: u64,
    pub evict_ids: Vec<String>,
    pub freed_bytes: u64,
    pub projected_bytes_after: u64,
    pub cap_bytes: u64,
    pub over_cap_after_eviction: bool,
}

pub fn resolution_px(resolution: Resolution) -> u32 {
    match resolution {
        Resolution::Unknown => 0,
        Resolution::Sd480 => 480,
        Resolution::Sd576 => 576,
        Resolution::Hd720 => 720,
        Resolution::Fhd1080 => 1080,
        Resolution::Uhd2160 => 2160,
    }
}

pub fn canonical_source_name(source: QualitySource, modifier: QualityModifier) -> &'static str {
    match (source, modifier) {
        (QualitySource::BlurayRaw, _) | (QualitySource::Bluray, QualityModifier::Remux) => {
            "bluray_remux"
        }
        (QualitySource::BrDisk, _) | (QualitySource::Bluray, QualityModifier::BrDisk) => "br_disk",
        (QualitySource::Tv, QualityModifier::RawHd) => "tv_raw",
        (QualitySource::Bluray, _) => "bluray",
        (QualitySource::WebDl, _) => "web_dl",
        (QualitySource::WebRip, _) => "web_rip",
        (QualitySource::Tv, _) => "tv",
        (QualitySource::Dvd, _) => "dvd",
        (QualitySource::Cam, _) => "cam",
        (QualitySource::Telesync, _) => "telesync",
        (QualitySource::Telecine, _) => "telecine",
        (QualitySource::Workprint, _) => "workprint",
        (QualitySource::Unknown, _) => "unknown",
    }
}

fn resolution_label(resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Unknown => "Unknown",
        Resolution::Sd480 => "480p",
        Resolution::Sd576 => "576p",
        Resolution::Hd720 => "720p",
        Resolution::Fhd1080 => "1080p",
        Resolution::Uhd2160 => "2160p",
    }
}

pub fn canonical_native_quality_name(
    quality: &Quality,
    modifier: Option<QualityModifier>,
) -> String {
    let modifier = modifier.unwrap_or_else(|| QualityModifier::infer_from_source(quality.source));
    let source = canonical_source_name(quality.source, modifier);

    match (source, quality.resolution, modifier) {
        ("unknown", Resolution::Unknown, _) => "Unknown".to_owned(),
        ("unknown", res, _) => format!("Unknown-{}", resolution_label(res)),
        ("workprint", _, _) => "WORKPRINT".to_owned(),
        ("cam", _, _) => "CAM".to_owned(),
        ("telesync", _, _) => "TELESYNC".to_owned(),
        ("telecine", _, _) => "TELECINE".to_owned(),
        ("br_disk", _, _) => "BR-DISK".to_owned(),
        ("tv_raw", _, _) => "Raw-HD".to_owned(),
        ("dvd", _, QualityModifier::Regional) => "REGIONAL".to_owned(),
        ("dvd", _, QualityModifier::Screener) => "DVDSCR".to_owned(),
        ("dvd", _, QualityModifier::Remux) => "DVD-R".to_owned(),
        ("dvd", _, _) => "DVD".to_owned(),
        ("bluray_remux", Resolution::Unknown, _) => "Remux-Unknown".to_owned(),
        ("bluray_remux", res, _) => format!("Remux-{}", resolution_label(res)),
        ("bluray", Resolution::Unknown, _) => "Bluray-Unknown".to_owned(),
        ("bluray", res, _) => format!("Bluray-{}", resolution_label(res)),
        ("web_dl", Resolution::Unknown, _) => "WEBDL-Unknown".to_owned(),
        ("web_dl", res, _) => format!("WEBDL-{}", resolution_label(res)),
        ("web_rip", Resolution::Unknown, _) => "WEBRip-Unknown".to_owned(),
        ("web_rip", res, _) => format!("WEBRip-{}", resolution_label(res)),
        ("tv", Resolution::Unknown, _) => "HDTV-Unknown".to_owned(),
        ("tv", Resolution::Sd480 | Resolution::Sd576, _) => "SDTV".to_owned(),
        ("tv", res, _) => format!("HDTV-{}", resolution_label(res)),
        _ => "Unknown".to_owned(),
    }
}

pub fn canonical_quality_name(
    dialect: AppDialect,
    quality: &Quality,
    modifier: Option<QualityModifier>,
) -> String {
    let modifier = modifier.unwrap_or_else(|| QualityModifier::infer_from_source(quality.source));

    match (dialect, quality.source, quality.resolution, modifier) {
        (_, QualitySource::Unknown, _, _) => "Unknown".to_owned(),
        (AppDialect::Radarr, QualitySource::Workprint, _, _) => "WORKPRINT".to_owned(),
        (AppDialect::Radarr, QualitySource::Cam, _, _) => "CAM".to_owned(),
        (AppDialect::Radarr, QualitySource::Telesync, _, _) => "TELESYNC".to_owned(),
        (AppDialect::Radarr, QualitySource::Telecine, _, _) => "TELECINE".to_owned(),
        (AppDialect::Radarr, QualitySource::Dvd, _, QualityModifier::Regional) => {
            "REGIONAL".to_owned()
        }
        (AppDialect::Radarr, QualitySource::Dvd, _, QualityModifier::Screener) => {
            "DVDSCR".to_owned()
        }
        (AppDialect::Radarr, QualitySource::Dvd, _, QualityModifier::Remux) => "DVD-R".to_owned(),
        (_, QualitySource::Dvd, _, _) => "DVD".to_owned(),
        (_, QualitySource::Tv, _, QualityModifier::RawHd) => "Raw-HD".to_owned(),
        (_, QualitySource::Tv, Resolution::Hd720, _) => "HDTV-720p".to_owned(),
        (_, QualitySource::Tv, Resolution::Fhd1080, _) => "HDTV-1080p".to_owned(),
        (_, QualitySource::Tv, Resolution::Uhd2160, _) => "HDTV-2160p".to_owned(),
        (_, QualitySource::Tv, _, _) => "SDTV".to_owned(),
        (_, QualitySource::WebDl, Resolution::Sd480 | Resolution::Unknown, _) => {
            "WEBDL-480p".to_owned()
        }
        (_, QualitySource::WebDl, Resolution::Sd576, _) => "WEBDL-480p".to_owned(),
        (_, QualitySource::WebDl, Resolution::Hd720, _) => "WEBDL-720p".to_owned(),
        (_, QualitySource::WebDl, Resolution::Fhd1080, _) => "WEBDL-1080p".to_owned(),
        (_, QualitySource::WebDl, Resolution::Uhd2160, _) => "WEBDL-2160p".to_owned(),
        (_, QualitySource::WebRip, Resolution::Sd480 | Resolution::Unknown, _) => {
            "WEBRip-480p".to_owned()
        }
        (_, QualitySource::WebRip, Resolution::Sd576, _) => "WEBRip-480p".to_owned(),
        (_, QualitySource::WebRip, Resolution::Hd720, _) => "WEBRip-720p".to_owned(),
        (_, QualitySource::WebRip, Resolution::Fhd1080, _) => "WEBRip-1080p".to_owned(),
        (_, QualitySource::WebRip, Resolution::Uhd2160, _) => "WEBRip-2160p".to_owned(),
        (AppDialect::Radarr, QualitySource::BrDisk, _, _)
        | (AppDialect::Radarr, QualitySource::Bluray, _, QualityModifier::BrDisk) => {
            "BR-DISK".to_owned()
        }
        (AppDialect::Radarr, QualitySource::BlurayRaw, Resolution::Uhd2160, _)
        | (
            AppDialect::Radarr,
            QualitySource::Bluray,
            Resolution::Uhd2160,
            QualityModifier::Remux,
        ) => "Remux-2160p".to_owned(),
        (AppDialect::Radarr, QualitySource::BlurayRaw, _, _)
        | (AppDialect::Radarr, QualitySource::Bluray, _, QualityModifier::Remux) => {
            "Remux-1080p".to_owned()
        }
        (AppDialect::Sonarr, QualitySource::BlurayRaw, Resolution::Uhd2160, _)
        | (
            AppDialect::Sonarr,
            QualitySource::Bluray,
            Resolution::Uhd2160,
            QualityModifier::Remux,
        ) => "Bluray-2160p Remux".to_owned(),
        (AppDialect::Sonarr, QualitySource::BlurayRaw, _, _)
        | (AppDialect::Sonarr, QualitySource::Bluray, _, QualityModifier::Remux) => {
            "Bluray-1080p Remux".to_owned()
        }
        (_, QualitySource::Bluray, Resolution::Sd480 | Resolution::Unknown, _) => {
            "Bluray-480p".to_owned()
        }
        (_, QualitySource::Bluray, Resolution::Sd576, _) => "Bluray-576p".to_owned(),
        (_, QualitySource::Bluray, Resolution::Hd720, _) => "Bluray-720p".to_owned(),
        (_, QualitySource::Bluray, Resolution::Fhd1080, _) => "Bluray-1080p".to_owned(),
        (_, QualitySource::Bluray, Resolution::Uhd2160, _) => "Bluray-2160p".to_owned(),
        _ => "Unknown".to_owned(),
    }
}
