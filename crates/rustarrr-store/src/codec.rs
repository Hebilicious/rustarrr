use chrono::NaiveDate;
use rustarrr_domain::{
    CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode, ExternalIds, MediaFile,
    MediaKind, MediaProbeSummary, RuleScore, Season, SubtitleFile, Title,
};
use serde_json::Value as JsonValue;
use surrealdb::types::{Datetime, RecordId, RecordIdKey, SurrealValue};

use crate::error::{StoreError, StoreResult};
use crate::types::{
    DownloadCheckpoint, EventRecord, ImportJournalMode, ImportJournalRecord, ImportJournalState,
    IndexerRecord, MediaTarget, MetadataCacheEntry, ProfileRecord, RecordRef, RulePackRecord,
};

pub(crate) fn record_id_key_string(id: &RecordId) -> String {
    match &id.key {
        RecordIdKey::String(s) => s.clone(),
        RecordIdKey::Number(n) => n.to_string(),
        RecordIdKey::Uuid(u) => u.to_string(),
        other => format!("{other:?}"),
    }
}

pub(crate) fn record_ref(id: &RecordId) -> RecordRef {
    RecordRef {
        table: id.table.to_string(),
        id: record_id_key_string(id),
    }
}

pub(crate) fn media_kind_to_str(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "movie",
        MediaKind::Series => "series",
        MediaKind::Anime => "anime",
    }
}

pub(crate) fn media_kind_from_str(value: &str) -> StoreResult<MediaKind> {
    match value {
        "movie" => Ok(MediaKind::Movie),
        "series" => Ok(MediaKind::Series),
        "anime" => Ok(MediaKind::Anime),
        other => Err(StoreError::Serialization(format!(
            "unknown media kind: {other}"
        ))),
    }
}

pub(crate) fn canon_status_to_str(status: CanonStatus) -> &'static str {
    match status {
        CanonStatus::Unknown => "unknown",
        CanonStatus::Canon => "canon",
        CanonStatus::Filler => "filler",
        CanonStatus::MixedCanonFiller => "mixed_canon_filler",
    }
}

pub(crate) fn canon_status_from_str(value: &str) -> StoreResult<CanonStatus> {
    match value {
        "unknown" => Ok(CanonStatus::Unknown),
        "canon" => Ok(CanonStatus::Canon),
        "filler" => Ok(CanonStatus::Filler),
        "mixed_canon_filler" => Ok(CanonStatus::MixedCanonFiller),
        other => Err(StoreError::Serialization(format!(
            "unknown canon status: {other}"
        ))),
    }
}

pub(crate) fn download_protocol_to_str(protocol: DownloadProtocol) -> &'static str {
    match protocol {
        DownloadProtocol::RealDebrid => "real_debrid",
        DownloadProtocol::BitTorrent => "bit_torrent",
        DownloadProtocol::QBittorrent => "q_bittorrent",
    }
}

pub(crate) fn download_protocol_from_str(value: &str) -> StoreResult<DownloadProtocol> {
    match value {
        "real_debrid" => Ok(DownloadProtocol::RealDebrid),
        "bit_torrent" => Ok(DownloadProtocol::BitTorrent),
        "q_bittorrent" => Ok(DownloadProtocol::QBittorrent),
        other => Err(StoreError::Serialization(format!(
            "unknown download protocol: {other}"
        ))),
    }
}

pub(crate) fn download_state_to_str(state: DownloadState) -> &'static str {
    match state {
        DownloadState::Queued => "queued",
        DownloadState::Resolving => "resolving",
        DownloadState::Downloading => "downloading",
        DownloadState::Completed => "completed",
        DownloadState::Seeding => "seeding",
        DownloadState::Paused => "paused",
        DownloadState::Failed => "failed",
        DownloadState::ReroutedToBitTorrent => "rerouted_to_bit_torrent",
    }
}

pub(crate) fn download_state_from_str(value: &str) -> StoreResult<DownloadState> {
    match value {
        "queued" => Ok(DownloadState::Queued),
        "resolving" => Ok(DownloadState::Resolving),
        "downloading" => Ok(DownloadState::Downloading),
        "completed" => Ok(DownloadState::Completed),
        "seeding" => Ok(DownloadState::Seeding),
        "paused" => Ok(DownloadState::Paused),
        "failed" => Ok(DownloadState::Failed),
        "rerouted_to_bit_torrent" => Ok(DownloadState::ReroutedToBitTorrent),
        other => Err(StoreError::Serialization(format!(
            "unknown download state: {other}"
        ))),
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct TitleRow {
    pub id: RecordId,
    pub kind: String,
    pub name: String,
    pub sort_name: String,
    pub year: Option<i64>,
    pub aliases: Vec<String>,
    pub external_ids: JsonValue,
    pub monitored: bool,
    pub profile_id: Option<String>,
    pub root_path: Option<String>,
    pub aired_episode_count: Option<i64>,
    pub added_at: Datetime,
}

impl TitleRow {
    pub(crate) fn into_domain(self) -> StoreResult<Title> {
        let external_ids: ExternalIds = serde_json::from_value(self.external_ids)?;
        let year = self
            .year
            .map(|y| {
                u16::try_from(y)
                    .map_err(|_| StoreError::Serialization(format!("invalid year: {y}")))
            })
            .transpose()?;
        let aired_episode_count = self
            .aired_episode_count
            .map(|c| {
                u32::try_from(c)
                    .map_err(|_| StoreError::Serialization(format!("invalid aired count: {c}")))
            })
            .transpose()?;
        Ok(Title {
            id: record_id_key_string(&self.id),
            kind: media_kind_from_str(&self.kind)?,
            name: self.name,
            sort_name: self.sort_name,
            year,
            aliases: self.aliases,
            external_ids,
            monitored: self.monitored,
            profile_id: self.profile_id,
            root_path: self.root_path,
            aired_episode_count,
            added_at: self.added_at.into_inner(),
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct SeasonRow {
    pub id: RecordId,
    pub title_id: String,
    pub season_number: i64,
    pub monitored: bool,
}

impl SeasonRow {
    pub(crate) fn into_domain(self) -> StoreResult<Season> {
        Ok(Season {
            id: record_id_key_string(&self.id),
            title_id: self.title_id,
            season_number: u32::try_from(self.season_number).map_err(|_| {
                StoreError::Serialization(format!("invalid season_number: {}", self.season_number))
            })?,
            monitored: self.monitored,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct EpisodeRow {
    pub id: RecordId,
    pub title_id: String,
    pub season_number: i64,
    pub episode_number: i64,
    pub absolute_number: Option<i64>,
    pub name: Option<String>,
    pub air_date: Option<String>,
    pub monitored: bool,
    pub canon_status: String,
}

impl EpisodeRow {
    pub(crate) fn into_domain(self) -> StoreResult<Episode> {
        let air_date = self
            .air_date
            .as_deref()
            .map(|s| {
                NaiveDate::parse_from_str(s, "%Y-%m-%d")
                    .map_err(|e| StoreError::Serialization(format!("invalid air_date `{s}`: {e}")))
            })
            .transpose()?;
        let absolute_number = self
            .absolute_number
            .map(|n| {
                u32::try_from(n)
                    .map_err(|_| StoreError::Serialization(format!("invalid absolute_number: {n}")))
            })
            .transpose()?;
        Ok(Episode {
            id: record_id_key_string(&self.id),
            title_id: self.title_id,
            season_number: u32::try_from(self.season_number).map_err(|_| {
                StoreError::Serialization(format!("invalid season_number: {}", self.season_number))
            })?,
            episode_number: u32::try_from(self.episode_number).map_err(|_| {
                StoreError::Serialization(format!(
                    "invalid episode_number: {}",
                    self.episode_number
                ))
            })?,
            absolute_number,
            name: self.name,
            air_date,
            monitored: self.monitored,
            canon_status: canon_status_from_str(&self.canon_status)?,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct DownloadRow {
    pub id: RecordId,
    pub protocol: String,
    pub name: String,
    pub state: String,
    pub progress_bps: i64,
    pub total_bytes: i64,
    pub downloaded_bytes: i64,
    pub output_path: Option<String>,
    pub error: Option<String>,
}

impl DownloadRow {
    pub(crate) fn into_domain(self) -> StoreResult<DownloadItem> {
        Ok(DownloadItem {
            id: record_id_key_string(&self.id),
            protocol: download_protocol_from_str(&self.protocol)?,
            name: self.name,
            state: download_state_from_str(&self.state)?,
            progress_bps: u16::try_from(self.progress_bps).map_err(|_| {
                StoreError::Serialization(format!("invalid progress_bps: {}", self.progress_bps))
            })?,
            total_bytes: u64::try_from(self.total_bytes).map_err(|_| {
                StoreError::Serialization(format!("invalid total_bytes: {}", self.total_bytes))
            })?,
            downloaded_bytes: u64::try_from(self.downloaded_bytes).map_err(|_| {
                StoreError::Serialization(format!(
                    "invalid downloaded_bytes: {}",
                    self.downloaded_bytes
                ))
            })?,
            output_path: self.output_path,
            error: self.error,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct DownloadCheckpointRow {
    pub id: RecordId,
    pub protocol: String,
    pub name: String,
    pub state: String,
    pub progress_bps: i64,
    pub total_bytes: i64,
    pub downloaded_bytes: i64,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub imported: bool,
    pub external_id: Option<String>,
    pub orchestrator_state: Option<String>,
    pub failure_cause: Option<JsonValue>,
    pub request: Option<JsonValue>,
    pub rerouted_from: Option<String>,
}

impl DownloadCheckpointRow {
    pub(crate) fn into_checkpoint(self) -> StoreResult<DownloadCheckpoint> {
        let rerouted_from = self
            .rerouted_from
            .as_deref()
            .map(download_protocol_from_str)
            .transpose()?;
        let item = DownloadRow {
            id: self.id,
            protocol: self.protocol,
            name: self.name,
            state: self.state,
            progress_bps: self.progress_bps,
            total_bytes: self.total_bytes,
            downloaded_bytes: self.downloaded_bytes,
            output_path: self.output_path,
            error: self.error,
        }
        .into_domain()?;
        Ok(DownloadCheckpoint {
            item,
            imported: self.imported,
            external_id: self.external_id,
            orchestrator_state: self.orchestrator_state,
            failure_cause: self.failure_cause,
            request: self.request,
            rerouted_from,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct MediaFileRow {
    pub id: RecordId,
    pub path: String,
    pub size_bytes: i64,
    pub crc32: Option<i64>,
    pub jellyfin_item_id: Option<String>,
    pub import_job_id: Option<String>,
    pub probe: JsonValue,
    pub imported_at: Datetime,
}

impl MediaFileRow {
    pub(crate) fn into_domain(self) -> StoreResult<MediaFile> {
        let (mf, _) = self.into_domain_with_job()?;
        Ok(mf)
    }

    pub(crate) fn into_domain_with_job(self) -> StoreResult<(MediaFile, Option<String>)> {
        let probe: MediaProbeSummary = serde_json::from_value(self.probe)?;
        let crc32 = self
            .crc32
            .map(|c| {
                u32::try_from(c)
                    .map_err(|_| StoreError::Serialization(format!("invalid crc32: {c}")))
            })
            .transpose()?;
        let import_job_id = self.import_job_id;
        let mf = MediaFile {
            id: record_id_key_string(&self.id),
            path: self.path,
            size_bytes: u64::try_from(self.size_bytes).map_err(|_| {
                StoreError::Serialization(format!("invalid size_bytes: {}", self.size_bytes))
            })?,
            crc32,
            jellyfin_item_id: self.jellyfin_item_id,
            probe,
            imported_at: self.imported_at.into_inner(),
        };
        Ok((mf, import_job_id))
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct SubtitleFileRow {
    pub id: RecordId,
    pub media_file_id: String,
    pub language: String,
    pub path: String,
    pub source: String,
    pub verified: bool,
    pub synced: bool,
}

impl SubtitleFileRow {
    pub(crate) fn into_domain(self) -> SubtitleFile {
        SubtitleFile {
            id: record_id_key_string(&self.id),
            media_file_id: self.media_file_id,
            language: self.language,
            path: self.path,
            source: self.source,
            verified: self.verified,
            synced: self.synced,
        }
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct IndexerRow {
    pub id: RecordId,
    pub name: String,
    pub definition: String,
    pub enabled: bool,
    pub priority: i64,
    pub settings: JsonValue,
    pub backoff_until: Option<Datetime>,
    pub last_error: Option<String>,
}

impl IndexerRow {
    pub(crate) fn into_record(self) -> StoreResult<IndexerRecord> {
        Ok(IndexerRecord {
            id: record_id_key_string(&self.id),
            name: self.name,
            definition: self.definition,
            enabled: self.enabled,
            priority: i32::try_from(self.priority).map_err(|_| {
                StoreError::Serialization(format!("invalid priority: {}", self.priority))
            })?,
            settings: self.settings,
            backoff_until: self.backoff_until.map(Datetime::into_inner),
            last_error: self.last_error,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct ProfileRow {
    pub id: RecordId,
    pub name: String,
    pub kind: String,
    pub cutoff_score: i64,
    pub upgrade_allowed: bool,
    pub required_subtitle_languages: Vec<String>,
    pub config: JsonValue,
}

impl ProfileRow {
    pub(crate) fn into_record(self) -> StoreResult<ProfileRecord> {
        Ok(ProfileRecord {
            id: record_id_key_string(&self.id),
            name: self.name,
            kind: media_kind_from_str(&self.kind)?,
            cutoff_score: i32::try_from(self.cutoff_score).map_err(|_| {
                StoreError::Serialization(format!("invalid cutoff_score: {}", self.cutoff_score))
            })?,
            upgrade_allowed: self.upgrade_allowed,
            required_subtitle_languages: self.required_subtitle_languages,
            config: self.config,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct RulePackRow {
    pub id: RecordId,
    pub name: String,
    pub version: String,
    pub enabled: bool,
    pub rego_source: String,
    pub updated_at: Datetime,
}

impl RulePackRow {
    pub(crate) fn into_record(self) -> RulePackRecord {
        RulePackRecord {
            id: record_id_key_string(&self.id),
            name: self.name,
            version: self.version,
            enabled: self.enabled,
            rego_source: self.rego_source,
            updated_at: self.updated_at.into_inner(),
        }
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct EventLogRow {
    pub seq: i64,
    pub event_type: String,
    pub entity_id: Option<String>,
    pub payload: JsonValue,
    pub occurred_at: Datetime,
}

impl EventLogRow {
    pub(crate) fn into_record(self) -> StoreResult<EventRecord> {
        Ok(EventRecord {
            seq: u64::try_from(self.seq).map_err(|_| {
                StoreError::Serialization(format!("invalid event seq: {}", self.seq))
            })?,
            event_type: self.event_type,
            entity_id: self.entity_id,
            payload: self.payload,
            occurred_at: self.occurred_at.into_inner(),
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct RuleScoreRow {
    pub rule_name: String,
    pub score: i64,
}

impl RuleScoreRow {
    pub(crate) fn from_domain(rule: &RuleScore) -> Self {
        Self {
            rule_name: rule.rule_name.clone(),
            score: i64::from(rule.score),
        }
    }

    pub(crate) fn into_domain(self) -> StoreResult<RuleScore> {
        Ok(RuleScore {
            rule_name: self.rule_name,
            score: i32::try_from(self.score).map_err(|_| {
                StoreError::Serialization(format!("invalid rule score: {}", self.score))
            })?,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct MetadataCacheRow {
    pub namespace: String,
    pub cache_key: String,
    pub payload: String,
    pub cached_at: Datetime,
    pub expires_at: Datetime,
}

impl MetadataCacheRow {
    pub(crate) fn into_entry(self) -> MetadataCacheEntry {
        MetadataCacheEntry {
            namespace: self.namespace,
            cache_key: self.cache_key,
            payload: self.payload,
            cached_at: self.cached_at.into_inner(),
            expires_at: self.expires_at.into_inner(),
        }
    }
}

pub(crate) fn import_journal_state_to_str(state: ImportJournalState) -> &'static str {
    match state {
        ImportJournalState::Planned => "planned",
        ImportJournalState::Staging => "staging",
        ImportJournalState::Verifying => "verifying",
        ImportJournalState::Committing => "committing",
        ImportJournalState::Aborting => "aborting",
        ImportJournalState::RollingBack => "rolling_back",
        ImportJournalState::Committed => "committed",
        ImportJournalState::Failed => "failed",
        ImportJournalState::RolledBack => "rolled_back",
    }
}

pub(crate) fn import_journal_state_from_str(value: &str) -> StoreResult<ImportJournalState> {
    match value {
        "planned" => Ok(ImportJournalState::Planned),
        "staging" => Ok(ImportJournalState::Staging),
        "verifying" => Ok(ImportJournalState::Verifying),
        "committing" => Ok(ImportJournalState::Committing),
        "aborting" => Ok(ImportJournalState::Aborting),
        "rolling_back" => Ok(ImportJournalState::RollingBack),
        "committed" => Ok(ImportJournalState::Committed),
        "failed" => Ok(ImportJournalState::Failed),
        "rolled_back" => Ok(ImportJournalState::RolledBack),
        other => Err(StoreError::Serialization(format!(
            "unknown import_journal state: {other}"
        ))),
    }
}

pub(crate) fn import_journal_mode_to_str(mode: ImportJournalMode) -> &'static str {
    match mode {
        ImportJournalMode::MoveAndRemove => "move_and_remove",
        ImportJournalMode::Hardlink => "hardlink",
        ImportJournalMode::HardlinkOrCopy => "hardlink_or_copy",
    }
}

pub(crate) fn import_journal_mode_from_str(value: &str) -> StoreResult<ImportJournalMode> {
    match value {
        "move_and_remove" => Ok(ImportJournalMode::MoveAndRemove),
        "hardlink" => Ok(ImportJournalMode::Hardlink),
        "hardlink_or_copy" => Ok(ImportJournalMode::HardlinkOrCopy),
        other => Err(StoreError::Serialization(format!(
            "unknown import_journal mode: {other}"
        ))),
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
pub(crate) struct ImportJournalRow {
    pub id: RecordId,
    pub state: String,
    pub target_table: String,
    pub target_id: String,
    pub download_id: Option<String>,
    pub media_file_id: String,
    pub source_path: String,
    pub stage_path: String,
    pub dest_path: String,
    pub mode: String,
    pub source_size_bytes: Option<i64>,
    pub source_crc32: Option<i64>,
    pub staged_crc32: Option<i64>,
    pub required_subtitle_languages: Vec<String>,
    pub error: Option<String>,
    pub created_at: Datetime,
    pub updated_at: Datetime,
}

impl ImportJournalRow {
    pub(crate) fn into_record(self) -> StoreResult<ImportJournalRecord> {
        let target = match self.target_table.as_str() {
            "title" => MediaTarget::Title { id: self.target_id },
            "episode" => MediaTarget::Episode { id: self.target_id },
            other => {
                return Err(StoreError::Serialization(format!(
                    "unknown import target table: {other}"
                )));
            }
        };
        let source_size_bytes = self
            .source_size_bytes
            .map(|n| {
                u64::try_from(n).map_err(|_| {
                    StoreError::Serialization(format!("invalid source_size_bytes: {n}"))
                })
            })
            .transpose()?;
        let source_crc32 = self
            .source_crc32
            .map(|c| {
                u32::try_from(c)
                    .map_err(|_| StoreError::Serialization(format!("invalid source_crc32: {c}")))
            })
            .transpose()?;
        let staged_crc32 = self
            .staged_crc32
            .map(|c| {
                u32::try_from(c)
                    .map_err(|_| StoreError::Serialization(format!("invalid staged_crc32: {c}")))
            })
            .transpose()?;
        Ok(ImportJournalRecord {
            id: record_id_key_string(&self.id),
            state: import_journal_state_from_str(&self.state)?,
            target,
            download_id: self.download_id,
            media_file_id: self.media_file_id,
            source_path: self.source_path,
            stage_path: self.stage_path,
            dest_path: self.dest_path,
            mode: import_journal_mode_from_str(&self.mode)?,
            source_size_bytes,
            source_crc32,
            staged_crc32,
            required_subtitle_languages: self.required_subtitle_languages,
            error: self.error,
            created_at: self.created_at.into_inner(),
            updated_at: self.updated_at.into_inner(),
        })
    }
}
