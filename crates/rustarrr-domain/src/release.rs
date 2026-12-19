use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseType {
    #[default]
    Unknown,
    Movie,
    SingleEpisode,
    MultiEpisode,
    SeasonPack,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualitySource {
    #[default]
    Unknown,
    Cam,
    Telesync,
    Telecine,
    Workprint,
    Dvd,
    Tv,
    WebDl,
    WebRip,
    Bluray,
    BlurayRaw,
    BrDisk,
}

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    #[default]
    Unknown,
    Sd480,
    Sd576,
    Hd720,
    Fhd1080,
    Uhd2160,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quality {
    pub source: QualitySource,
    pub resolution: Resolution,
    pub proper: bool,
    pub repack: bool,
    pub real: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedRelease {
    pub raw_title: String,
    pub title: String,
    pub year: Option<u16>,
    pub season: Option<u32>,
    #[serde(default)]
    pub seasons: Vec<u32>,
    pub episodes: Vec<u32>,
    pub absolute_episodes: Vec<u32>,
    pub release_type: ReleaseType,
    pub quality: Quality,
    pub video_codec: Option<String>,
    pub hdr: Vec<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
    pub release_group: Option<String>,
    pub languages: Vec<String>,
    pub edition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerRelease {
    pub guid: String,
    pub indexer_id: String,
    pub title: String,
    pub download_url: Option<String>,
    pub magnet_uri: Option<String>,
    pub info_hash: Option<String>,
    pub size_bytes: Option<u64>,
    pub seeders: Option<u32>,
    pub leechers: Option<u32>,
    pub published_at: Option<DateTime<Utc>>,
    pub categories: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleScore {
    pub rule_name: String,
    pub score: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyDecision {
    pub accepted: bool,
    pub total_score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
}
