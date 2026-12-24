use std::collections::BTreeMap;
use std::fmt;

use rustarrr_meta::redact_url;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Movie,
    Series,
    Anime,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CanonStatus {
    #[default]
    Unknown,
    Canon,
    Filler,
    MixedCanonFiller,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DownloadProtocol {
    RealDebrid,
    BitTorrent,
    QBittorrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Queued,
    Resolving,
    Downloading,
    Completed,
    Seeding,
    Paused,
    Failed,
    ReroutedToBitTorrent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthSeverity {
    Ok,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubtitleSyncMode {
    Auto,
    Cue,
    Audio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PolicyKind {
    Scoring,
    Lifecycle,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExternalIds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anidb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anilist: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mal: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jellyfin: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RuleScore {
    pub rule_name: String,
    pub score: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyDecisionSummary {
    pub accepted: bool,
    pub total_score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthIssue {
    pub component: String,
    pub severity: HealthSeverity,
    pub cause: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleFindInput {
    #[schemars(length(min = 1, max = 256))]
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MediaKind>,
    #[schemars(range(min = 1888, max = 2100))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    #[schemars(range(min = 1, max = 100))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleMatch {
    pub title_id: String,
    pub kind: MediaKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub external_ids: ExternalIds,
    pub in_library: bool,
    pub monitored: bool,
    pub streamable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleFindOutput {
    pub items: Vec<TitleMatch>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum TitleFindFailure {
    MetadataUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleGetInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SeasonSummary {
    pub season_number: u32,
    pub monitored: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeSummary {
    pub episode_id: String,
    pub season_number: u32,
    pub episode_number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absolute_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub air_date: Option<String>,
    pub monitored: bool,
    pub canon_status: CanonStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MediaFileSummary {
    pub media_file_id: String,
    pub title_id: String,
    pub path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc32: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jellyfin_item_id: Option<String>,
    pub audio_languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleSummary {
    pub subtitle_id: String,
    pub media_file_id: String,
    pub language: String,
    pub path: String,
    pub source: String,
    pub verified: bool,
    pub synced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub event: String,
    pub timestamp: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleGetOutput {
    pub title_id: String,
    pub kind: MediaKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub external_ids: ExternalIds,
    pub monitored: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aired_episode_count: Option<u32>,
    pub seasons: Vec<SeasonSummary>,
    pub episodes: Vec<EpisodeSummary>,
    pub files: Vec<MediaFileSummary>,
    pub subtitles: Vec<SubtitleSummary>,
    pub history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum TitleGetFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAddInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    pub kind: MediaKind,
    #[schemars(length(min = 1, max = 256))]
    pub name: String,
    #[schemars(range(min = 1888, max = 2100))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seasons: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitored: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_now: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryAddOutput {
    pub title_id: String,
    pub monitored: bool,
    pub profile_id: String,
    pub search_queued: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum LibraryAddFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
    ProfileNotFound {
        #[serde(rename = "profileId")]
        profile_id: String,
    },
    AlreadyInLibrary {
        #[serde(rename = "titleId")]
        title_id: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryListInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MediaKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitored: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[schemars(range(min = 1, max = 200))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItemSummary {
    pub title_id: String,
    pub kind: MediaKind,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub monitored: bool,
    pub profile_id: String,
    pub file_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryListOutput {
    pub items: Vec<LibraryItemSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum LibraryListFailure {
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStatusInput {
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FileReadinessStatus {
    pub title_id: String,
    pub media_file_id: String,
    pub path: String,
    pub ready: bool,
    pub audio_languages: Vec<String>,
    pub subtitles: Vec<SubtitleSummary>,
    pub missing_languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStatusOutput {
    pub items: Vec<FileReadinessStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum LibraryStatusFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRemoveInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_files: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancel_downloads: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryRemoveOutput {
    pub title_id: String,
    pub removed_from_db: bool,
    pub deleted_files: u32,
    pub removed_from_jellyfin: bool,
    pub cancelled_downloads: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum LibraryRemoveFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
    CleanupFailed {
        stage: String,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryImportInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    #[schemars(length(min = 1, max = 1024))]
    pub source_path: String,
    #[schemars(range(min = 0, max = 1000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[schemars(range(min = 0, max = 100000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardlink: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportedFileSummary {
    pub media_file_id: String,
    pub destination_path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc32: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryImportOutput {
    pub media_file_id: String,
    pub title_id: String,
    pub destination_path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc32: Option<u32>,
    pub jellyfin_notified: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_files: Vec<ImportedFileSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum LibraryImportFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
    ImportFailed {
        message: String,
    },
    VerificationFailed {
        message: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadListInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<DownloadState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<DownloadProtocol>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItemSummary {
    pub download_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    pub protocol: DownloadProtocol,
    pub name: String,
    pub state: DownloadState,
    #[schemars(range(min = 0, max = 10000))]
    pub progress_bps: u16,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadListOutput {
    pub items: Vec<DownloadItemSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DownloadListFailure {
    ClientUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadReleasesInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    #[schemars(range(min = 0, max = 1000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[schemars(range(min = 0, max = 100000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_rejected: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EvaluatedRelease {
    pub release_guid: String,
    pub indexer_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeders: Option<u32>,
    pub decision: PolicyDecisionSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadReleasesOutput {
    pub title_id: String,
    pub releases: Vec<EvaluatedRelease>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DownloadReleasesFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
    IndexerUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadGrabInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    #[schemars(length(min = 1, max = 256))]
    pub release_guid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<DownloadProtocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadGrabOutput {
    pub download_id: String,
    pub release_guid: String,
    pub protocol: DownloadProtocol,
    pub state: DownloadState,
    pub decision: PolicyDecisionSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DownloadGrabFailure {
    ReleaseNotFound {
        #[serde(rename = "releaseGuid")]
        release_guid: String,
    },
    RejectedByPolicy {
        rejections: Vec<String>,
    },
    ClientUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadMagnetInput {
    #[schemars(length(min = 8, max = 4096))]
    pub magnet_uri: String,
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<DownloadProtocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequential: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadMagnetOutput {
    pub download_id: String,
    pub protocol: DownloadProtocol,
    pub state: DownloadState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DownloadMagnetFailure {
    InvalidMagnet { message: String },
    ClientUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCancelInput {
    #[schemars(length(min = 1, max = 128))]
    pub download_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delete_data: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCancelOutput {
    pub download_id: String,
    pub cancelled: bool,
    pub deleted_data: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DownloadCancelFailure {
    DownloadNotFound {
        #[serde(rename = "downloadId")]
        download_id: String,
    },
    InvalidState {
        #[serde(rename = "downloadId")]
        download_id: String,
        state: DownloadState,
        message: String,
    },
    ClientUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StreamFindInput {
    #[schemars(length(min = 1, max = 128))]
    pub title_id: String,
    #[schemars(range(min = 0, max = 1000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season: Option<u32>,
    #[schemars(range(min = 0, max = 100000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode: Option<u32>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CachedStream {
    pub stream_id: String,
    pub url: String,
    pub quality: String,
    pub audio: String,
    pub size_bytes: u64,
    pub cached: bool,
    pub provider: String,
}

impl fmt::Debug for CachedStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted = crate::config::RedactedUrl::new(&self.url).redacted();
        f.debug_struct("CachedStream")
            .field("stream_id", &self.stream_id)
            .field("url", &redacted)
            .field("quality", &self.quality)
            .field("audio", &self.audio)
            .field("size_bytes", &self.size_bytes)
            .field("cached", &self.cached)
            .field("provider", &self.provider)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StreamFindOutput {
    pub title_id: String,
    pub streams: Vec<CachedStream>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum StreamFindFailure {
    TitleNotFound {
        #[serde(rename = "titleId")]
        title_id: String,
    },
    DebridUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerAddInput {
    #[schemars(length(min = 1, max = 128))]
    pub name: String,
    #[schemars(length(min = 1, max = 128))]
    pub definition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[schemars(range(min = 1, max = 100))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solver_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerSummary {
    pub indexer_id: String,
    pub name: String,
    pub definition: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub priority: u32,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub solver_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerAddOutput {
    pub indexer: IndexerSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum IndexerAddFailure {
    DefinitionNotFound { definition: String },
    AlreadyExists { name: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerListInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled_only: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerListOutput {
    pub items: Vec<IndexerSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum IndexerListFailure {
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerTestInput {
    #[schemars(length(min = 1, max = 128))]
    pub indexer_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerTestOutput {
    pub indexer_id: String,
    pub reachable: bool,
    pub latency_ms: u32,
    pub sample_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum IndexerTestFailure {
    IndexerNotFound {
        #[serde(rename = "indexerId")]
        indexer_id: String,
    },
    IndexerUnavailable {
        message: String,
    },
    SolverUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerSearchInput {
    #[schemars(length(min = 1, max = 256))]
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer_ids: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<u32>>,
    #[schemars(range(min = 1, max = 200))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RawIndexerResult {
    pub guid: String,
    pub indexer_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seeders: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magnet_uri: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct IndexerSearchOutput {
    pub items: Vec<RawIndexerResult>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum IndexerSearchFailure {
    IndexerNotFound {
        #[serde(rename = "indexerId")]
        indexer_id: String,
    },
    IndexerUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleFindInput {
    #[schemars(length(min = 1, max = 128))]
    pub media_file_id: String,
    #[schemars(length(min = 1, max = 16))]
    pub languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleCandidateSummary {
    pub candidate_id: String,
    pub provider: String,
    pub language: String,
    pub release_match: String,
    #[schemars(range(min = 0, max = 100))]
    pub score: u8,
    pub hearing_impaired: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleFindOutput {
    pub media_file_id: String,
    pub candidates: Vec<SubtitleCandidateSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum SubtitleFindFailure {
    MediaFileNotFound {
        #[serde(rename = "mediaFileId")]
        media_file_id: String,
    },
    ProviderUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleGetInput {
    #[schemars(length(min = 1, max = 128))]
    pub media_file_id: String,
    #[schemars(length(min = 2, max = 16))]
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract_embedded: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_translate: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleGetOutput {
    pub subtitle: SubtitleSummary,
    pub ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum SubtitleGetFailure {
    MediaFileNotFound {
        #[serde(rename = "mediaFileId")]
        media_file_id: String,
    },
    SubtitleLanguageNotFound {
        language: String,
    },
    SubtitleGuardFailed {
        reason: String,
    },
    ProviderUnavailable {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleSyncInput {
    #[schemars(length(min = 1, max = 128))]
    pub subtitle_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<SubtitleSyncMode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleSyncOutput {
    pub subtitle_id: String,
    pub offset_ms: i64,
    pub mode_used: SubtitleSyncMode,
    pub synced: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum SubtitleSyncFailure {
    SubtitleFileNotFound {
        #[serde(rename = "subtitleId")]
        subtitle_id: String,
    },
    SyncFailed {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleCheckInput {
    #[schemars(length(min = 1, max = 128))]
    pub subtitle_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleCheckOutput {
    pub subtitle_id: String,
    pub language: String,
    pub passed: bool,
    #[schemars(range(min = 0, max = 100))]
    pub script_share_pct: u8,
    pub encoding_repaired: bool,
    pub issues: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum SubtitleCheckFailure {
    SubtitleFileNotFound {
        #[serde(rename = "subtitleId")]
        subtitle_id: String,
    },
    SubtitleGuardFailed {
        reason: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QualityProfile {
    pub profile_id: String,
    pub name: String,
    pub cutoff: String,
    pub upgrade_allowed: bool,
    #[schemars(range(min = -100000, max = 100000))]
    pub min_custom_format_score: i32,
    pub wanted_subtitle_languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileListOutput {
    pub items: Vec<QualityProfile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum ProfileListFailure {
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSetInput {
    #[schemars(length(min = 1, max = 128))]
    pub profile_id: String,
    #[schemars(length(min = 1, max = 128))]
    pub name: String,
    #[schemars(length(min = 1, max = 64))]
    pub cutoff: String,
    pub upgrade_allowed: bool,
    #[schemars(range(min = -100000, max = 100000))]
    pub min_custom_format_score: i32,
    pub wanted_subtitle_languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSetOutput {
    pub profile: QualityProfile,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum ProfileSetFailure {
    InvalidProfile { message: String },
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyPack {
    pub policy_id: String,
    pub name: String,
    pub kind: PolicyKind,
    pub rego_source: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyListOutput {
    pub items: Vec<PolicyPack>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum PolicyListFailure {
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicySetInput {
    #[schemars(length(min = 1, max = 128))]
    pub policy_id: String,
    #[schemars(length(min = 1, max = 128))]
    pub name: String,
    pub kind: PolicyKind,
    #[schemars(length(min = 1, max = 262144))]
    pub rego_source: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicySetOutput {
    pub policy: PolicyPack,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum PolicySetFailure {
    InvalidPolicy { message: String },
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthGetOutput {
    pub healthy: bool,
    pub issues: Vec<HealthIssue>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum HealthGetFailure {
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaemonServeInput {
    #[schemars(length(min = 1, max = 256))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[schemars(range(min = 0, max = 65535))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[schemars(range(min = 0, max = 65535))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capnp_port: Option<u16>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaemonServeOutput {
    pub http_url: String,
    pub mcp_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capnp_address: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DaemonServeFailure {
    InvalidBindAddress { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum DaemonMcpFailure {
    TransportClosed { message: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TitleEventFilter {
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEventFilter {
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_id: Option<String>,
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthChangedFilter {
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseGrabbedPayload {
    pub download_id: String,
    pub title_id: String,
    pub release_guid: String,
    pub release_title: String,
    pub indexer_id: String,
    pub protocol: DownloadProtocol,
    pub decision: PolicyDecisionSummary,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressedPayload {
    pub download_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    pub protocol: DownloadProtocol,
    pub state: DownloadState,
    #[schemars(range(min = 0, max = 10000))]
    pub progress_bps: u16,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadCompletedPayload {
    pub download_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    pub protocol: DownloadProtocol,
    pub output_path: String,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DownloadFailedPayload {
    pub download_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_id: Option<String>,
    pub protocol: DownloadProtocol,
    pub cause: String,
    pub rerouted_to_bit_torrent: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryImportedPayload {
    pub media_file_id: String,
    pub title_id: String,
    pub path: String,
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crc32: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jellyfin_item_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LibraryReadyPayload {
    pub media_file_id: String,
    pub title_id: String,
    pub path: String,
    pub verified_languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct EpisodeAiredPayload {
    pub title_id: String,
    pub episode_id: String,
    pub season_number: u32,
    pub episode_number: u32,
    pub search_started: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthChangedPayload {
    pub healthy: bool,
    pub issue: HealthIssue,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrateImportInput {
    #[schemars(length(min = 1, max = 512))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radarr_url: Option<String>,
    #[schemars(length(min = 1, max = 512))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sonarr_url: Option<String>,
    #[schemars(length(min = 1, max = 512))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prowlarr_url: Option<String>,
    #[schemars(length(min = 1, max = 512))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bazarr_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dry_run: Option<bool>,
    #[schemars(range(min = 1, max = 1000))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
}

impl fmt::Debug for MigrateImportInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MigrateImportInput")
            .field("radarr_url", &self.radarr_url.as_deref().map(redact_url))
            .field("sonarr_url", &self.sonarr_url.as_deref().map(redact_url))
            .field(
                "prowlarr_url",
                &self.prowlarr_url.as_deref().map(redact_url),
            )
            .field("bazarr_url", &self.bazarr_url.as_deref().map(redact_url))
            .field("dry_run", &self.dry_run)
            .field("page_size", &self.page_size)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportCategoryCount {
    pub source: u64,
    pub persisted: u64,
    pub matched: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportCompiledPackSummary {
    pub app: String,
    pub pack_id: String,
    pub custom_format_count: u64,
    pub compiled_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MigrateImportOutput {
    pub dry_run: bool,
    pub zero_loss: bool,
    pub movies: ImportCategoryCount,
    pub series: ImportCategoryCount,
    pub seasons: ImportCategoryCount,
    pub episodes: ImportCategoryCount,
    pub media_files: ImportCategoryCount,
    pub subtitles: ImportCategoryCount,
    pub indexers: ImportCategoryCount,
    pub profiles: ImportCategoryCount,
    pub custom_formats: ImportCategoryCount,
    pub rule_packs: ImportCategoryCount,
    pub history_entries: ImportCategoryCount,
    pub blocklist_entries: ImportCategoryCount,
    pub compiled_packs: Vec<ImportCompiledPackSummary>,
    pub discrepancies: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum MigrateImportFailure {
    SourceUnavailable { app: String, message: String },
    PolicyCompileFailed { app: String, message: String },
    StoreUnavailable { message: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShadowDiffInput {
    #[schemars(length(min = 1, max = 128))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[schemars(length(min = 1, max = 32))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[schemars(range(min = 1, max = 500))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShadowRunSummary {
    pub run_id: String,
    pub app: String,
    pub started_at: String,
    pub completed_at: String,
    pub candidates_evaluated: u64,
    pub matches: u64,
    pub divergences: u64,
    pub feed_indexers_ok: u64,
    pub feed_indexers_failed: u64,
    pub feed_errors: Vec<String>,
    pub feed_candidates_evaluated: u64,
    pub history_replay_candidates_evaluated: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShadowDivergenceSummary {
    pub divergence_id: String,
    pub run_id: String,
    pub app: String,
    pub target_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub release_title: String,
    pub rustarrr_decision: String,
    pub legacy_action: String,
    pub divergence_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub improvement_reason: Option<String>,
    pub score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
    pub recorded_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShadowDiffOutput {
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
    pub runs: Vec<ShadowRunSummary>,
    pub divergences: Vec<ShadowDivergenceSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "_tag")]
pub enum ShadowDiffFailure {
    RunNotFound {
        #[serde(rename = "runId")]
        run_id: String,
    },
    StoreUnavailable {
        message: String,
    },
}
