use std::fmt;
use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, Utc};
use rustarrr_domain::{
    DownloadItem, DownloadProtocol, DownloadState, IndexerRelease, MediaKind, ParsedRelease,
    PolicyDecision, RuleScore, Title,
};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

const DEFAULT_SURREALKV_PARAMS: &[(&str, &str)] = &[
    ("block_cache_capacity", "16777216"),
    ("max_memtable_size", "8388608"),
    ("vlog_max_file_size", "16777216"),
    ("wal_preallocation", "false"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreEndpoint {
    Memory,
    SurrealKv(PathBuf),
    WebSocket(String),
}

impl StoreEndpoint {
    pub(crate) fn to_connect_uri(&self) -> String {
        match self {
            Self::Memory => "mem://".to_owned(),
            Self::SurrealKv(path) => {
                let raw = path.display().to_string();
                let (base, existing_query) = match raw.split_once('?') {
                    Some((base, query)) => (base, Some(query)),
                    None => (raw.as_str(), None),
                };
                let mut params: Vec<String> = existing_query
                    .into_iter()
                    .flat_map(|q| q.split('&'))
                    .filter(|pair| !pair.is_empty())
                    .map(str::to_owned)
                    .collect();
                for &(key, value) in DEFAULT_SURREALKV_PARAMS {
                    let has_key = params.iter().any(|pair| {
                        pair.split_once('=')
                            .map_or(pair.as_str(), |(k, _)| k)
                            .eq_ignore_ascii_case(key)
                    });
                    if !has_key {
                        params.push(format!("{key}={value}"));
                    }
                }
                format!("surrealkv://{base}?{}", params.join("&"))
            }
            Self::WebSocket(url) => url.clone(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum StoreCredentials {
    Root {
        username: String,
        password: String,
    },
    Namespace {
        namespace: String,
        username: String,
        password: String,
    },
    Database {
        namespace: String,
        database: String,
        username: String,
        password: String,
    },
    Token(String),
}

impl fmt::Debug for StoreCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root { username, .. } => f
                .debug_struct("Root")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Namespace {
                namespace,
                username,
                ..
            } => f
                .debug_struct("Namespace")
                .field("namespace", namespace)
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Database {
                namespace,
                database,
                username,
                ..
            } => f
                .debug_struct("Database")
                .field("namespace", namespace)
                .field("database", database)
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Token(_) => f.debug_tuple("Token").field(&"[REDACTED]").finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreConfig {
    pub endpoint: StoreEndpoint,
    pub namespace: String,
    pub database: String,
    pub credentials: Option<StoreCredentials>,
}

impl StoreConfig {
    pub fn memory() -> Self {
        Self {
            endpoint: StoreEndpoint::Memory,
            namespace: "rustarrr".to_owned(),
            database: "main".to_owned(),
            credentials: None,
        }
    }

    pub fn surrealkv(path: impl Into<PathBuf>) -> Self {
        Self {
            endpoint: StoreEndpoint::SurrealKv(path.into()),
            namespace: "rustarrr".to_owned(),
            database: "main".to_owned(),
            credentials: None,
        }
    }

    pub fn websocket(url: impl Into<String>) -> Self {
        Self {
            endpoint: StoreEndpoint::WebSocket(url.into()),
            namespace: "rustarrr".to_owned(),
            database: "main".to_owned(),
            credentials: None,
        }
    }

    pub fn with_credentials(mut self, credentials: StoreCredentials) -> Self {
        self.credentials = Some(credentials);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    pub seq: u64,
    pub event_type: String,
    pub entity_id: Option<String>,
    pub payload: JsonValue,
    pub occurred_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexerRecord {
    pub id: String,
    pub name: String,
    pub definition: String,
    pub enabled: bool,
    pub priority: i32,
    pub settings: JsonValue,
    pub backoff_until: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRecord {
    pub id: String,
    pub name: String,
    pub kind: MediaKind,
    pub cutoff_score: i32,
    pub upgrade_allowed: bool,
    pub required_subtitle_languages: Vec<String>,
    pub config: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulePackRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub rego_source: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum MediaTarget {
    Title { id: String },
    Episode { id: String },
}

impl MediaTarget {
    pub(crate) fn table(&self) -> &'static str {
        match self {
            Self::Title { .. } => "title",
            Self::Episode { .. } => "episode",
        }
    }

    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Title { id } | Self::Episode { id } => id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrabAttempt {
    pub download_id: String,
    pub download_state: DownloadState,
    pub imported: bool,
    pub media_file_id: Option<String>,
    pub media_file_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseEvaluationInput {
    pub release_id: String,
    pub release: IndexerRelease,
    pub parsed: Option<ParsedRelease>,
    pub target: MediaTarget,
    pub decision: PolicyDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseEvaluationSummary {
    pub release_id: String,
    pub release_title: String,
    pub indexer_id: String,
    pub accepted: bool,
    pub score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
    pub grabbed: bool,
    pub attempts: Vec<GrabAttempt>,
    pub download_id: Option<String>,
    pub download_state: Option<DownloadState>,
    pub media_file_id: Option<String>,
    pub media_file_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrabProvenance {
    pub target: MediaTarget,
    pub winner: Option<ReleaseEvaluationSummary>,
    pub candidates: Vec<ReleaseEvaluationSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSubtitleTarget {
    pub title_id: String,
    pub title_name: String,
    pub episode_id: String,
    pub season_number: u32,
    pub episode_number: u32,
    pub air_date: NaiveDate,
    pub media_file_id: String,
    pub media_file_path: String,
    pub required_languages: Vec<String>,
    pub verified_languages: Vec<String>,
    pub missing_languages: Vec<String>,
    pub unverified_languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RecordRef {
    pub table: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum DeleteScope {
    Title { id: String },
    Episode { id: String },
    MediaFile { id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteTargets {
    pub db_records: Vec<RecordRef>,
    pub file_paths: Vec<String>,
    pub jellyfin_item_ids: Vec<String>,
    pub active_download_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadStateUpdate {
    pub state: DownloadState,
    pub progress_bps: u16,
    pub downloaded_bytes: u64,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub event_type: String,
    pub payload: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadCheckpoint {
    pub item: DownloadItem,
    pub imported: bool,
    pub external_id: Option<String>,
    pub orchestrator_state: Option<String>,
    pub failure_cause: Option<JsonValue>,
    pub request: Option<JsonValue>,
    pub rerouted_from: Option<DownloadProtocol>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TitleSearchHit {
    pub title: Title,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataCacheEntry {
    pub namespace: String,
    pub cache_key: String,
    pub payload: String,
    pub cached_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportJournalState {
    Planned,
    Staging,
    Verifying,
    Committing,
    Aborting,
    RollingBack,
    Committed,
    Failed,
    RolledBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportJournalMode {
    MoveAndRemove,
    Hardlink,
    HardlinkOrCopy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportJournalRecord {
    pub id: String,
    pub state: ImportJournalState,
    pub target: MediaTarget,
    pub download_id: Option<String>,
    pub media_file_id: String,
    pub source_path: String,
    pub stage_path: String,
    pub dest_path: String,
    pub mode: ImportJournalMode,
    pub source_size_bytes: Option<u64>,
    pub source_crc32: Option<u32>,
    pub staged_crc32: Option<u32>,
    pub required_subtitle_languages: Vec<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntryRecord {
    pub id: String,
    pub source_app: String,
    pub source_id: String,
    pub event_type: String,
    pub title_id: Option<String>,
    pub episode_id: Option<String>,
    pub source_title: Option<String>,
    pub quality: Option<String>,
    pub languages: Vec<String>,
    pub custom_format_score: Option<i32>,
    pub download_id: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub payload: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlocklistEntryRecord {
    pub id: String,
    pub source_app: String,
    pub source_id: String,
    pub title_id: Option<String>,
    pub episode_ids: Vec<String>,
    pub source_title: String,
    pub indexer: Option<String>,
    pub protocol: Option<String>,
    pub quality: Option<String>,
    pub message: Option<String>,
    pub recorded_at: DateTime<Utc>,
    pub payload: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowRunRecord {
    pub id: String,
    pub app: String,
    pub started_at: DateTime<Utc>,
    pub completed_at: DateTime<Utc>,
    pub candidates_evaluated: u64,
    pub matches: u64,
    pub divergences: u64,
    pub feed_indexers_ok: u64,
    pub feed_indexers_failed: u64,
    pub feed_errors: Vec<String>,
    pub feed_candidates_evaluated: u64,
    pub history_replay_candidates_evaluated: u64,
    pub summary: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowDivergenceRecord {
    pub id: String,
    pub run_id: String,
    pub app: String,
    pub target_kind: String,
    pub target_id: Option<String>,
    pub release_id: Option<String>,
    pub release_title: String,
    pub rustarrr_decision: String,
    pub legacy_action: String,
    pub divergence_kind: String,
    pub score: i32,
    pub matched_rules: Vec<RuleScore>,
    pub rejections: Vec<String>,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowDivergenceLinks {
    pub run_ids: Vec<String>,
    pub target_refs: Vec<RecordRef>,
    pub release_ids: Vec<String>,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn parse_surrealkv_uri(uri: &str) -> (&str, BTreeMap<String, String>) {
        let rest = uri
            .strip_prefix("surrealkv://")
            .expect("expected surrealkv:// scheme");
        let (path, query) = rest.split_once('?').expect("expected query string");
        let mut params = BTreeMap::new();
        for pair in query.split('&') {
            let (k, v) = pair.split_once('=').expect("expected key=value pair");
            let prev = params.insert(k.to_ascii_lowercase(), v.to_owned());
            assert!(prev.is_none(), "duplicate query parameter `{k}` in `{uri}`");
        }
        (path, params)
    }

    #[test]
    fn surrealkv_connect_uri_applies_bounded_defaults_and_preserves_overrides() {
        let default_uri =
            StoreEndpoint::SurrealKv(PathBuf::from("/data/rustarrr")).to_connect_uri();
        let (path, params) = parse_surrealkv_uri(&default_uri);
        assert_eq!(path, "/data/rustarrr");
        assert_eq!(params.len(), 4);
        assert_eq!(
            params.get("block_cache_capacity").map(String::as_str),
            Some("16777216")
        );
        assert_eq!(
            params.get("max_memtable_size").map(String::as_str),
            Some("8388608")
        );
        assert_eq!(
            params.get("vlog_max_file_size").map(String::as_str),
            Some("16777216")
        );
        assert_eq!(
            params.get("wal_preallocation").map(String::as_str),
            Some("false")
        );

        let override_uri = StoreEndpoint::SurrealKv(PathBuf::from(
            "/data/rustarrr?WAL_PREALLOCATION=true&sync=every&block_cache_capacity=33554432",
        ))
        .to_connect_uri();
        let (override_path, override_params) = parse_surrealkv_uri(&override_uri);
        assert_eq!(override_path, "/data/rustarrr");
        assert_eq!(override_params.len(), 5);
        assert_eq!(
            override_params.get("wal_preallocation").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            override_params.get("sync").map(String::as_str),
            Some("every")
        );
        assert_eq!(
            override_params
                .get("block_cache_capacity")
                .map(String::as_str),
            Some("33554432")
        );
        assert_eq!(
            override_params.get("max_memtable_size").map(String::as_str),
            Some("8388608")
        );
        assert_eq!(
            override_params
                .get("vlog_max_file_size")
                .map(String::as_str),
            Some("16777216")
        );
    }
}
