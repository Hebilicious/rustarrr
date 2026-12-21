use std::collections::BTreeMap;

use rustarrr_domain::{
    DownloadItem, Episode, IndexerRelease, MediaFile, MediaProbeSummary, PolicyDecision, Season,
    SubtitleFile, Title,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use surrealdb::types::{Datetime, RecordId, SurrealValue};

use crate::Store;
use crate::codec::{
    DownloadRow, HistoryEntryRow, IndexerRow, ReleaseRow, RuleScoreRow, SeasonRow, SubtitleFileRow,
    canon_status_to_str, media_kind_to_str, record_id_key_string,
};
use crate::error::{StoreError, StoreResult};
use crate::types::{HistoryEntryRecord, IndexerRecord, MediaTarget};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaFileRecord {
    pub file: MediaFile,
    pub title_id: Option<String>,
    pub episode_id: Option<String>,
    pub required_subtitle_languages: Vec<String>,
    pub ready_emitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadWithTarget {
    pub item: DownloadItem,
    pub title_id: Option<String>,
    pub episode_id: Option<String>,
    pub imported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluatedReleaseRecord {
    pub release_id: String,
    pub release: IndexerRelease,
    pub decision: PolicyDecision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventLogBounds {
    pub oldest_seq: Option<u64>,
    pub latest_seq: u64,
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct RichMediaFileRow {
    id: RecordId,
    path: String,
    size_bytes: i64,
    crc32: Option<i64>,
    jellyfin_item_id: Option<String>,
    probe: JsonValue,
    required_subtitle_languages: Vec<String>,
    ready_emitted: bool,
    imported_at: Datetime,
    direct_title_ids: Vec<RecordId>,
    episode_ids: Vec<RecordId>,
    episode_title_ids: Vec<RecordId>,
}

impl RichMediaFileRow {
    fn into_record(self, fallback_title_id: Option<&str>) -> StoreResult<MediaFileRecord> {
        let probe: MediaProbeSummary = serde_json::from_value(self.probe)?;
        let crc32 = self
            .crc32
            .map(|c| {
                u32::try_from(c)
                    .map_err(|_| StoreError::Serialization(format!("invalid crc32: {c}")))
            })
            .transpose()?;
        let file = MediaFile {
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
        let title_id = self
            .direct_title_ids
            .first()
            .or_else(|| self.episode_title_ids.first())
            .map(record_id_key_string)
            .or_else(|| fallback_title_id.map(str::to_owned));
        let episode_id = self.episode_ids.first().map(record_id_key_string);
        Ok(MediaFileRecord {
            file,
            title_id,
            episode_id,
            required_subtitle_languages: self.required_subtitle_languages,
            ready_emitted: self.ready_emitted,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct TitleMediaFilesRow {
    direct_files: Vec<RichMediaFileRow>,
    episode_files: Vec<RichMediaFileRow>,
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct DownloadTargetRow {
    id: RecordId,
    protocol: String,
    name: String,
    state: String,
    progress_bps: i64,
    total_bytes: i64,
    downloaded_bytes: i64,
    output_path: Option<String>,
    error: Option<String>,
    imported: bool,
    direct_title_ids: Vec<RecordId>,
    episode_ids: Vec<RecordId>,
    episode_title_ids: Vec<RecordId>,
}

impl DownloadTargetRow {
    fn into_record(self) -> StoreResult<DownloadWithTarget> {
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
        let title_id = self
            .direct_title_ids
            .first()
            .or_else(|| self.episode_title_ids.first())
            .map(record_id_key_string);
        let episode_id = self.episode_ids.first().map(record_id_key_string);
        Ok(DownloadWithTarget {
            item,
            title_id,
            episode_id,
            imported: self.imported,
        })
    }
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct EvaluatedReleaseEdgeRow {
    release_id: RecordId,
    release: Option<ReleaseRow>,
    accepted: bool,
    score: i64,
    matched_rules: Vec<RuleScoreRow>,
    rejections: Vec<String>,
}

#[derive(Debug, Clone, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct SeqRow {
    seq: i64,
}

impl Store {
    pub async fn list_seasons_for_title(&self, title_id: &str) -> StoreResult<Vec<Season>> {
        let mut response = self
            .db
            .query("SELECT * FROM season WHERE title_id = $title_id ORDER BY season_number ASC")
            .bind(("title_id", title_id.to_owned()))
            .await?
            .check()?;
        let rows: Vec<SeasonRow> = response.take(0)?;
        rows.into_iter().map(SeasonRow::into_domain).collect()
    }

    pub async fn get_media_file_record(
        &self,
        media_file_id: &str,
    ) -> StoreResult<Option<MediaFileRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT \
                    id, path, size_bytes, crc32, jellyfin_item_id, probe, \
                    required_subtitle_languages, ready_emitted, imported_at, \
                    <-backed_by<-title.id AS direct_title_ids, \
                    <-backed_by<-episode.id AS episode_ids, \
                    <-backed_by<-episode<-has_episode<-season<-has_season<-title.id AS episode_title_ids \
                 FROM ONLY type::record('media_file', $id)",
            )
            .bind(("id", media_file_id.to_owned()))
            .await?
            .check()?;
        let row: Option<RichMediaFileRow> = response.take(0)?;
        row.map(|r| r.into_record(None)).transpose()
    }

    pub async fn list_media_files_for_title(
        &self,
        title_id: &str,
    ) -> StoreResult<Vec<MediaFileRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT \
                    ->backed_by->media_file.{ \
                        id, path, size_bytes, crc32, jellyfin_item_id, probe, \
                        required_subtitle_languages, ready_emitted, imported_at, \
                        direct_title_ids: <-backed_by<-title.id, \
                        episode_ids: <-backed_by<-episode.id, \
                        episode_title_ids: <-backed_by<-episode<-has_episode<-season<-has_season<-title.id \
                    } AS direct_files, \
                    ->has_season->season->has_episode->episode->backed_by->media_file.{ \
                        id, path, size_bytes, crc32, jellyfin_item_id, probe, \
                        required_subtitle_languages, ready_emitted, imported_at, \
                        direct_title_ids: <-backed_by<-title.id, \
                        episode_ids: <-backed_by<-episode.id, \
                        episode_title_ids: <-backed_by<-episode<-has_episode<-season<-has_season<-title.id \
                    } AS episode_files \
                 FROM ONLY type::record('title', $title_id)",
            )
            .bind(("title_id", title_id.to_owned()))
            .await?
            .check()?;
        let row: Option<TitleMediaFilesRow> = response.take(0)?;
        let Some(row) = row else {
            return Ok(Vec::new());
        };
        let mut by_id = BTreeMap::new();
        for item in row.direct_files.into_iter().chain(row.episode_files) {
            let rec = item.into_record(Some(title_id))?;
            by_id.entry(rec.file.id.clone()).or_insert(rec);
        }
        let mut out: Vec<MediaFileRecord> = by_id.into_values().collect();
        out.sort_by(|a, b| a.file.path.cmp(&b.file.path));
        Ok(out)
    }

    pub async fn list_all_media_files(&self) -> StoreResult<Vec<MediaFileRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT \
                    id, path, size_bytes, crc32, jellyfin_item_id, probe, \
                    required_subtitle_languages, ready_emitted, imported_at, \
                    <-backed_by<-title.id AS direct_title_ids, \
                    <-backed_by<-episode.id AS episode_ids, \
                    <-backed_by<-episode<-has_episode<-season<-has_season<-title.id AS episode_title_ids \
                 FROM media_file \
                 ORDER BY path ASC",
            )
            .await?
            .check()?;
        let rows: Vec<RichMediaFileRow> = response.take(0)?;
        rows.into_iter().map(|r| r.into_record(None)).collect()
    }

    pub async fn get_subtitle_file(&self, subtitle_id: &str) -> StoreResult<Option<SubtitleFile>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('subtitle_file', $id)")
            .bind(("id", subtitle_id.to_owned()))
            .await?
            .check()?;
        let row: Option<SubtitleFileRow> = response.take(0)?;
        Ok(row.map(SubtitleFileRow::into_domain))
    }

    pub async fn list_subtitles_for_media_file(
        &self,
        media_file_id: &str,
    ) -> StoreResult<Vec<SubtitleFile>> {
        let mut response = self
            .db
            .query(
                "SELECT * FROM subtitle_file \
                 WHERE media_file_id = $media_file_id \
                 ORDER BY language ASC",
            )
            .bind(("media_file_id", media_file_id.to_owned()))
            .await?
            .check()?;
        let rows: Vec<SubtitleFileRow> = response.take(0)?;
        Ok(rows.into_iter().map(SubtitleFileRow::into_domain).collect())
    }

    pub async fn get_indexer(&self, indexer_id: &str) -> StoreResult<Option<IndexerRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('indexer', $id)")
            .bind(("id", indexer_id.to_owned()))
            .await?
            .check()?;
        let row: Option<IndexerRow> = response.take(0)?;
        row.map(IndexerRow::into_record).transpose()
    }

    pub async fn get_download_with_target(
        &self,
        download_id: &str,
    ) -> StoreResult<Option<DownloadWithTarget>> {
        let mut response = self
            .db
            .query(
                "SELECT \
                    id, protocol, name, state, progress_bps, total_bytes, downloaded_bytes, \
                    output_path, error, imported, \
                    ->grabbed_for->title.id AS direct_title_ids, \
                    ->grabbed_for->episode.id AS episode_ids, \
                    ->grabbed_for->episode<-has_episode<-season<-has_season<-title.id AS episode_title_ids \
                 FROM ONLY type::record('download', $id)",
            )
            .bind(("id", download_id.to_owned()))
            .await?
            .check()?;
        let row: Option<DownloadTargetRow> = response.take(0)?;
        row.map(DownloadTargetRow::into_record).transpose()
    }

    pub async fn list_downloads_with_targets(&self) -> StoreResult<Vec<DownloadWithTarget>> {
        let mut response = self
            .db
            .query(
                "SELECT \
                    id, protocol, name, state, progress_bps, total_bytes, downloaded_bytes, \
                    output_path, error, imported, \
                    ->grabbed_for->title.id AS direct_title_ids, \
                    ->grabbed_for->episode.id AS episode_ids, \
                    ->grabbed_for->episode<-has_episode<-season<-has_season<-title.id AS episode_title_ids \
                 FROM download \
                 ORDER BY updated_at ASC",
            )
            .await?
            .check()?;
        let rows: Vec<DownloadTargetRow> = response.take(0)?;
        rows.into_iter()
            .map(DownloadTargetRow::into_record)
            .collect()
    }

    pub async fn link_download_target(
        &self,
        download_id: &str,
        target: &MediaTarget,
    ) -> StoreResult<()> {
        let target_rec = RecordId::new(target.table(), target.id().to_owned());
        self.db
            .query(
                "BEGIN TRANSACTION; \
                 LET $dl = type::record('download', $download_id); \
                 IF (SELECT VALUE id FROM ONLY $dl) = NONE { \
                    THROW 'download not found'; \
                 }; \
                 IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'download target not found'; \
                 }; \
                 DELETE grabbed_for WHERE in = $dl AND out != $target; \
                 IF array::len(SELECT VALUE id FROM grabbed_for WHERE in = $dl AND out = $target) = 0 { \
                    RELATE $dl->grabbed_for->$target; \
                 }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("download_id", download_id.to_owned()))
            .bind(("target", target_rec))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn list_releases_for_target(
        &self,
        target: &MediaTarget,
    ) -> StoreResult<Vec<EvaluatedReleaseRecord>> {
        let target_rec = RecordId::new(target.table(), target.id().to_owned());
        let mut response = self
            .db
            .query(
                "SELECT \
                    in.id AS release_id, \
                    in.* AS release, \
                    accepted, \
                    score, \
                    matched_rules, \
                    rejections \
                 FROM evaluated_for \
                 WHERE out = $target \
                 ORDER BY score DESC",
            )
            .bind(("target", target_rec))
            .await?
            .check()?;
        let rows: Vec<EvaluatedReleaseEdgeRow> = response.take(0)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(rel_row) = row.release else {
                continue;
            };
            let release_id = record_id_key_string(&row.release_id);
            let release = rel_row.into_domain()?;
            let matched_rules = row
                .matched_rules
                .into_iter()
                .map(RuleScoreRow::into_domain)
                .collect::<StoreResult<Vec<_>>>()?;
            let total_score = i32::try_from(row.score).map_err(|_| {
                StoreError::Serialization(format!("invalid evaluation score: {}", row.score))
            })?;
            out.push(EvaluatedReleaseRecord {
                release_id,
                release,
                decision: PolicyDecision {
                    accepted: row.accepted,
                    total_score,
                    matched_rules,
                    rejections: row.rejections,
                },
            });
        }
        Ok(out)
    }

    pub async fn list_history_for_title(
        &self,
        title_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<HistoryEntryRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT * FROM history_entry \
                 WHERE title_id = $title_id \
                 ORDER BY occurred_at DESC \
                 LIMIT $limit",
            )
            .bind(("title_id", title_id.to_owned()))
            .bind(("limit", i64::try_from(limit).unwrap_or(i64::MAX)))
            .await?
            .check()?;
        let rows: Vec<HistoryEntryRow> = response.take(0)?;
        rows.into_iter().map(HistoryEntryRow::into_record).collect()
    }

    pub async fn list_provenance_history_for_title(
        &self,
        title_id: &str,
    ) -> StoreResult<Vec<HistoryEntryRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT * FROM history_entry \
                 WHERE title_id = $title_id \
                   AND source_title != NONE \
                   AND string::lowercase(event_type) INSIDE ['library.imported', 'downloadfolderimported', 'grabbed', 'download.grabbed'] \
                 ORDER BY occurred_at DESC",
            )
            .bind(("title_id", title_id.to_owned()))
            .await?
            .check()?;
        let rows: Vec<HistoryEntryRow> = response.take(0)?;
        rows.into_iter().map(HistoryEntryRow::into_record).collect()
    }

    pub async fn event_log_bounds(&self) -> StoreResult<EventLogBounds> {
        let mut response = self
            .db
            .query(
                "SELECT seq FROM event_log ORDER BY seq ASC LIMIT 1; \
                 SELECT seq FROM ONLY event_counter:main; \
                 SELECT seq FROM event_log ORDER BY seq DESC LIMIT 1;",
            )
            .await?
            .check()?;
        let oldest_rows: Vec<SeqRow> = response.take(0)?;
        let counter_row: Option<SeqRow> = response.take(1)?;
        let newest_rows: Vec<SeqRow> = response.take(2)?;

        let oldest_seq = oldest_rows.first().and_then(|r| u64::try_from(r.seq).ok());
        let counter_seq = counter_row
            .and_then(|r| u64::try_from(r.seq).ok())
            .unwrap_or(0);
        let newest_seq = newest_rows
            .first()
            .and_then(|r| u64::try_from(r.seq).ok())
            .unwrap_or(0);

        Ok(EventLogBounds {
            oldest_seq,
            latest_seq: counter_seq.max(newest_seq),
        })
    }

    pub async fn prune_events_before(&self, min_seq: u64) -> StoreResult<u64> {
        let _guard = self.write_lock.lock().await;
        let mut response = self
            .db
            .query("DELETE event_log WHERE seq < $min_seq RETURN BEFORE")
            .bind(("min_seq", i64::try_from(min_seq).unwrap_or(i64::MAX)))
            .await?
            .check()?;
        let rows: Vec<SeqRow> = response.take(0)?;
        Ok(rows.len() as u64)
    }

    pub async fn create_title_graph_atomic(
        &self,
        title: &Title,
        seasons: &[Season],
        episodes: &[(String, Episode)],
    ) -> StoreResult<bool> {
        let _guard = self.write_lock.lock().await;
        let external_ids = serde_json::to_value(&title.external_ids)?;
        let season_payload: Vec<JsonValue> = seasons
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "title_id": s.title_id,
                    "season_number": i64::from(s.season_number),
                    "monitored": s.monitored,
                })
            })
            .collect();
        let episode_payload: Vec<JsonValue> = episodes
            .iter()
            .map(|(season_id, ep)| {
                let mut obj = serde_json::Map::new();
                obj.insert("season_id".to_owned(), json!(season_id));
                obj.insert("id".to_owned(), json!(ep.id));
                obj.insert("title_id".to_owned(), json!(ep.title_id));
                obj.insert(
                    "season_number".to_owned(),
                    json!(i64::from(ep.season_number)),
                );
                obj.insert(
                    "episode_number".to_owned(),
                    json!(i64::from(ep.episode_number)),
                );
                if let Some(abs) = ep.absolute_number {
                    obj.insert("absolute_number".to_owned(), json!(i64::from(abs)));
                }
                if let Some(name) = &ep.name {
                    obj.insert("name".to_owned(), json!(name));
                }
                if let Some(air_date) = ep.air_date {
                    obj.insert(
                        "air_date".to_owned(),
                        json!(air_date.format("%Y-%m-%d").to_string()),
                    );
                }
                obj.insert("monitored".to_owned(), json!(ep.monitored));
                obj.insert(
                    "canon_status".to_owned(),
                    json!(canon_status_to_str(ep.canon_status)),
                );
                JsonValue::Object(obj)
            })
            .collect();

        let query_res = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $t = type::record('title', $title_id); \
                 IF (SELECT VALUE id FROM ONLY $t) != NONE { \
                    THROW 'title_already_exists'; \
                 }; \
                 CREATE ONLY $t SET \
                    kind = $kind, \
                    name = $name, \
                    sort_name = $sort_name, \
                    year = $year, \
                    aliases = $aliases, \
                    external_ids = $external_ids, \
                    monitored = $monitored, \
                    profile_id = $profile_id, \
                    root_path = $root_path, \
                    aired_episode_count = $aired_episode_count, \
                    added_at = $added_at; \
                 FOR $s IN $seasons { \
                    LET $srec = type::record('season', $s.id); \
                    UPSERT ONLY $srec SET \
                        title_id = $s.title_id, \
                        season_number = $s.season_number, \
                        monitored = $s.monitored; \
                    DELETE has_season WHERE out = $srec AND in != $t; \
                    IF array::len(SELECT VALUE id FROM has_season WHERE in = $t AND out = $srec) = 0 { \
                        RELATE $t->has_season->$srec; \
                    }; \
                 }; \
                 FOR $e IN $episodes { \
                    LET $srec = type::record('season', $e.season_id); \
                    IF (SELECT VALUE id FROM ONLY $srec) = NONE { \
                        THROW 'season not found'; \
                    }; \
                    LET $erec = type::record('episode', $e.id); \
                    UPSERT ONLY $erec SET \
                        title_id = $e.title_id, \
                        season_number = $e.season_number, \
                        episode_number = $e.episode_number, \
                        absolute_number = $e.absolute_number, \
                        name = $e.name, \
                        air_date = $e.air_date, \
                        monitored = $e.monitored, \
                        canon_status = $e.canon_status; \
                    DELETE has_episode WHERE out = $erec AND in != $srec; \
                    IF array::len(SELECT VALUE id FROM has_episode WHERE in = $srec AND out = $erec) = 0 { \
                        RELATE $srec->has_episode->$erec; \
                    }; \
                 }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("title_id", title.id.clone()))
            .bind(("kind", media_kind_to_str(title.kind).to_owned()))
            .bind(("name", title.name.clone()))
            .bind(("sort_name", title.sort_name.clone()))
            .bind(("year", title.year.map(i64::from)))
            .bind(("aliases", title.aliases.clone()))
            .bind(("external_ids", external_ids))
            .bind(("monitored", title.monitored))
            .bind(("profile_id", title.profile_id.clone()))
            .bind(("root_path", title.root_path.clone()))
            .bind((
                "aired_episode_count",
                title.aired_episode_count.map(i64::from),
            ))
            .bind(("added_at", Datetime::from(title.added_at)))
            .bind(("seasons", season_payload))
            .bind(("episodes", episode_payload))
            .await;

        match query_res {
            Ok(resp) => match resp.check() {
                Ok(_) => Ok(true),
                Err(err) if err.to_string().contains("title_already_exists") => Ok(false),
                Err(err) => Err(StoreError::Database(err.to_string())),
            },
            Err(err) if err.to_string().contains("title_already_exists") => Ok(false),
            Err(err) => Err(StoreError::Database(err.to_string())),
        }
    }
}
