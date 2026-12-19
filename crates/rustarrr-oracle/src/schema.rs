use std::collections::BTreeMap;

use rustarrr_domain::{MediaKind, ParsedRelease, Quality, ReleaseType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OracleApp {
    Radarr,
    Sonarr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseOrigin {
    LiveFeed,
    SyntheticEdgeCase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleProvenance {
    pub oracle_app: OracleApp,
    pub oracle_version: String,
    pub prowlarr_version: Option<String>,
    pub collected_date: String,
    pub total_cases: usize,
    pub live_feed_cases: usize,
    pub synthetic_cases: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleParseAnswer {
    pub parsed: bool,
    pub title: String,
    pub year: Option<u16>,
    pub season: Option<u32>,
    pub episodes: Vec<u32>,
    pub absolute_episodes: Vec<u32>,
    pub release_type: ReleaseType,
    pub quality: Quality,
    pub release_group: Option<String>,
    pub languages: Vec<String>,
    pub edition: Option<String>,
    pub oracle_quality_name: Option<String>,
    pub is_daily: bool,
    pub is_absolute_numbering: bool,
}

impl OracleParseAnswer {
    pub fn to_parsed_release(&self, raw_title: &str) -> ParsedRelease {
        ParsedRelease {
            raw_title: raw_title.to_owned(),
            title: self.title.clone(),
            year: self.year,
            season: self.season,
            episodes: self.episodes.clone(),
            absolute_episodes: self.absolute_episodes.clone(),
            release_type: self.release_type,
            quality: self.quality.clone(),
            video_codec: None,
            hdr: Vec::new(),
            audio_codec: None,
            audio_channels: None,
            release_group: self.release_group.clone(),
            languages: self.languages.clone(),
            edition: self.edition.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseCorpusCase {
    pub id: String,
    pub media_kind: MediaKind,
    pub origin: CaseOrigin,
    pub tags: Vec<String>,
    pub raw_title: String,
    pub expected: OracleParseAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseCorpusFixture {
    pub provenance: OracleProvenance,
    pub cases: Vec<ParseCorpusCase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFixturesProvenance {
    pub radarr_version: String,
    pub sonarr_version: String,
    pub collected_date: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleCustomFormatSpec {
    pub name: String,
    pub implementation: String,
    pub negate: bool,
    pub required: bool,
    pub fields: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleCustomFormat {
    pub app: OracleApp,
    pub name: String,
    pub specifications: Vec<OracleCustomFormatSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleQualityItem {
    pub name: String,
    pub allowed: bool,
    pub source: Option<String>,
    pub resolution: Option<u32>,
    pub modifier: Option<String>,
    pub items: Vec<OracleQualityItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleFormatScore {
    pub name: String,
    pub score: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleQualityProfile {
    pub app: OracleApp,
    pub name: String,
    pub upgrade_allowed: bool,
    pub cutoff_name: Option<String>,
    pub min_format_score: i32,
    pub cutoff_format_score: i32,
    pub items: Vec<OracleQualityItem>,
    pub format_scores: Vec<OracleFormatScore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpectationSource {
    OracleParseApi,
    DerivedFromOracleProfileRules,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyScoringCase {
    pub id: String,
    pub app: OracleApp,
    pub profile_name: String,
    pub raw_title: String,
    pub title_original_language: String,
    pub parsed_languages: Vec<String>,
    pub quality_name: Option<String>,
    pub quality_allowed: bool,
    pub oracle_matched_custom_formats: Vec<String>,
    pub expectation_source: ExpectationSource,
    pub expected_cf_score: i32,
    pub expected_accepted: bool,
    pub expected_rejections: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyFixtures {
    pub provenance: PolicyFixturesProvenance,
    pub custom_formats: Vec<OracleCustomFormat>,
    pub quality_profiles: Vec<OracleQualityProfile>,
    pub scoring_cases: Vec<PolicyScoringCase>,
}
