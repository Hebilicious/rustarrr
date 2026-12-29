mod app_queries;
mod codec;
mod download_lifecycle;
mod error;
mod events;
mod queries;
mod types;

use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use rustarrr_domain::{
    DownloadItem, Episode, IndexerRelease, MediaFile, MediaKind, ParsedRelease, PolicyDecision,
    Season, SubtitleFile, Title,
};
use serde_json::{Value as JsonValue, json};
use surrealdb::engine::any::{self, Any};
use surrealdb::opt::auth;
use surrealdb::types::{Datetime, RecordId, SurrealValue};
use surrealdb::{IndexedResults, Surreal};
use tokio::sync::Mutex;

pub use crate::app_queries::{
    DownloadWithTarget, EvaluatedReleaseRecord, EventLogBounds, MediaFileRecord,
};
use crate::codec::{
    BlocklistEntryRow, CountRow, DownloadCheckpointRow, DownloadRow, EpisodeRow, EventLogRow,
    HistoryEntryRow, ImportJournalRow, IndexerRow, MediaFileRow, MetadataCacheRow, ProfileRow,
    ReleaseRow, RulePackRow, RuleScoreRow, SeasonRow, ShadowDivergenceRow, ShadowRunRow,
    SubtitleFileRow, TitleRow, canon_status_to_str, download_protocol_to_str,
    download_state_from_str, download_state_to_str, import_journal_mode_to_str,
    import_journal_state_to_str, media_kind_to_str, record_id_key_string, record_ref,
};
use crate::download_lifecycle::{
    DownloadLifecycle, transition_grab, transition_import, transition_progress,
};
pub use crate::error::{StoreError, StoreResult};
pub use crate::events::EventSubscription;
pub use crate::types::{
    BlocklistEntryRecord, DeleteScope, DeleteTargets, DownloadCheckpoint, DownloadStateUpdate,
    EventRecord, GrabAttempt, GrabProvenance, HistoryEntryRecord, ImportJournalMode,
    ImportJournalRecord, ImportJournalState, IndexerRecord, MediaTarget, MetadataCacheEntry,
    MissingSubtitleTarget, ProfileRecord, RecordRef, ReleaseEvaluationInput,
    ReleaseEvaluationSummary, RulePackRecord, ShadowDivergenceLinks, ShadowDivergenceRecord,
    ShadowRunRecord, StoreConfig, StoreCredentials, StoreEndpoint, TitleSearchHit,
};
pub use rustarrr_domain;

const SCHEMA_0001_INIT: &str = include_str!("../schema/0001_init.surql");
const SCHEMA_0002_METADATA_CACHE: &str = include_str!("../schema/0002_metadata_cache.surql");
const SCHEMA_0003_DOWNLOAD_CHECKPOINTS: &str =
    include_str!("../schema/0003_download_checkpoints.surql");
const SCHEMA_0004_IMPORTER_AND_SHADOW: &str =
    include_str!("../schema/0004_importer_and_shadow.surql");
const SCHEMA_0005_IMPORT_JOURNAL: &str = include_str!("../schema/0005_import_journal.surql");
const SCHEMA_0006_SHADOW_IMPROVEMENT_REASON: &str =
    include_str!("../schema/0006_shadow_improvement_reason.surql");

const SCHEMA_MIGRATION_TABLE_DDL: &str = "\
DEFINE TABLE IF NOT EXISTS schema_migration SCHEMAFULL;\n\
DEFINE FIELD IF NOT EXISTS version ON TABLE schema_migration TYPE int;\n\
DEFINE FIELD IF NOT EXISTS applied_at ON TABLE schema_migration TYPE datetime;\n\
";

const SCHEMA_MIGRATIONS: &[(u32, &str)] = &[
    (1, SCHEMA_0001_INIT),
    (2, SCHEMA_0002_METADATA_CACHE),
    (3, SCHEMA_0003_DOWNLOAD_CHECKPOINTS),
    (4, SCHEMA_0004_IMPORTER_AND_SHADOW),
    (5, SCHEMA_0005_IMPORT_JOURNAL),
    (6, SCHEMA_0006_SHADOW_IMPROVEMENT_REASON),
];

pub const LATEST_SCHEMA_VERSION: u32 = SCHEMA_MIGRATIONS[SCHEMA_MIGRATIONS.len() - 1].0;

async fn read_schema_version(db: &Surreal<Any>) -> StoreResult<Option<i64>> {
    match db
        .query("SELECT VALUE version FROM ONLY schema_migration:current")
        .await?
        .check()
    {
        Ok(mut response) => Ok(response.take(0)?),
        Err(err) => {
            let mut info_resp = db.query("INFO FOR DB").await?.check()?;
            let info: Option<JsonValue> = info_resp.take(0)?;
            let table_exists = info
                .and_then(|v| {
                    v.get("tables")
                        .and_then(JsonValue::as_object)
                        .map(|tables| tables.contains_key("schema_migration"))
                })
                .unwrap_or(false);
            if !table_exists {
                return Ok(None);
            }
            Err(err.into())
        }
    }
}

async fn apply_schema_migrations(db: &Surreal<Any>) -> StoreResult<()> {
    let current = match read_schema_version(db).await? {
        None => 0u32,
        Some(v) if v < 0 || v > i64::from(LATEST_SCHEMA_VERSION) => {
            return Err(StoreError::InvalidInput(format!(
                "unsupported database schema version {v} (expected 0..={LATEST_SCHEMA_VERSION})"
            )));
        }
        Some(v) => u32::try_from(v).expect("validated non-negative schema version"),
    };

    if current == LATEST_SCHEMA_VERSION {
        return Ok(());
    }

    db.query(SCHEMA_MIGRATION_TABLE_DDL).await?.check()?;
    for &(version, sql) in SCHEMA_MIGRATIONS {
        if version <= current {
            continue;
        }
        db.query(sql).await?.check()?;
        db.query(
            "UPSERT schema_migration:current SET \
                version = IF version != NONE AND version > $version { version } ELSE { $version }, \
                applied_at = time::now()",
        )
        .bind(("version", i64::from(version)))
        .await?
        .check()?;
    }

    Ok(())
}

async fn initialize_store_connection(db: &Surreal<Any>, config: &StoreConfig) -> StoreResult<()> {
    if let Some(credentials) = &config.credentials {
        match credentials {
            StoreCredentials::Root { username, password } => {
                db.signin(auth::Root {
                    username: username.clone(),
                    password: password.clone(),
                })
                .await?;
            }
            StoreCredentials::Namespace {
                namespace,
                username,
                password,
            } => {
                db.signin(auth::Namespace {
                    namespace: namespace.clone(),
                    username: username.clone(),
                    password: password.clone(),
                })
                .await?;
            }
            StoreCredentials::Database {
                namespace,
                database,
                username,
                password,
            } => {
                db.signin(auth::Database {
                    namespace: namespace.clone(),
                    database: database.clone(),
                    username: username.clone(),
                    password: password.clone(),
                })
                .await?;
            }
            StoreCredentials::Token(token) => {
                db.authenticate(token.as_str()).await?;
            }
        }
    }
    db.use_ns(&config.namespace)
        .use_db(&config.database)
        .await?;
    apply_schema_migrations(db).await
}

fn metadata_cache_record_id(namespace: &str, cache_key: &str) -> String {
    format!("{}:{}:{}", namespace.len(), namespace, cache_key)
}

// SurrealDB 4.1 reserves the final result slot of a BEGIN..COMMIT batch for COMMIT (NONE),
// so the preceding RETURN statement sits at `num_statements() - 2`.
fn txn_return_index(response: &IndexedResults) -> usize {
    response.num_statements().saturating_sub(2)
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct DownloadLifecycleRow {
    state: String,
    imported: bool,
}

#[derive(Debug, SurrealValue)]
#[surreal(crate = "surrealdb::types")]
struct ReleaseEvaluationBindRow {
    release_id: String,
    guid: String,
    indexer_id: String,
    title: String,
    download_url: Option<String>,
    magnet_uri: Option<String>,
    info_hash: Option<String>,
    size_bytes: Option<i64>,
    seeders: Option<i64>,
    leechers: Option<i64>,
    published_at: Option<Datetime>,
    categories: Vec<i64>,
    parsed: Option<JsonValue>,
    target: RecordId,
    accepted: bool,
    score: i64,
    matched_rules: Vec<RuleScoreRow>,
    rejections: Vec<String>,
}

impl ReleaseEvaluationBindRow {
    fn from_parts(
        release_id: &str,
        release: &IndexerRelease,
        parsed: Option<&ParsedRelease>,
        target: &MediaTarget,
        decision: &PolicyDecision,
    ) -> StoreResult<Self> {
        let parsed = parsed.map(serde_json::to_value).transpose()?;
        let size_bytes = release
            .size_bytes
            .map(|n| {
                i64::try_from(n)
                    .map_err(|_| StoreError::InvalidInput(format!("size_bytes overflow: {n}")))
            })
            .transpose()?;
        let categories: Vec<i64> = release.categories.iter().copied().map(i64::from).collect();
        let matched_rules: Vec<RuleScoreRow> = decision
            .matched_rules
            .iter()
            .map(RuleScoreRow::from_domain)
            .collect();
        let target = RecordId::new(target.table(), target.id().to_owned());

        Ok(Self {
            release_id: release_id.to_owned(),
            guid: release.guid.clone(),
            indexer_id: release.indexer_id.clone(),
            title: release.title.clone(),
            download_url: release.download_url.clone(),
            magnet_uri: release.magnet_uri.clone(),
            info_hash: release.info_hash.clone(),
            size_bytes,
            seeders: release.seeders.map(i64::from),
            leechers: release.leechers.map(i64::from),
            published_at: release.published_at.map(Datetime::from),
            categories,
            parsed,
            target,
            accepted: decision.accepted,
            score: i64::from(decision.total_score),
            matched_rules,
            rejections: decision.rejections.clone(),
        })
    }
}

#[derive(Clone)]
pub struct Store {
    db: Surreal<Any>,
    write_lock: Arc<Mutex<()>>,
}

impl Store {
    pub async fn open(config: &StoreConfig) -> StoreResult<Self> {
        #[cfg(not(feature = "protocol-ws"))]
        if matches!(config.endpoint, StoreEndpoint::WebSocket(_)) {
            return Err(StoreError::InvalidInput(
                "websocket endpoint requires the `protocol-ws` feature".to_owned(),
            ));
        }
        let db = any::connect(config.endpoint.to_connect_uri()).await?;
        if let Err(err) = initialize_store_connection(&db, config).await {
            let _ = db.shutdown().await;
            return Err(err);
        }
        Ok(Self {
            db,
            write_lock: Arc::new(Mutex::new(())),
        })
    }

    pub async fn schema_version(&self) -> StoreResult<u32> {
        match read_schema_version(&self.db).await? {
            Some(v) if (0..=i64::from(LATEST_SCHEMA_VERSION)).contains(&v) => {
                Ok(u32::try_from(v).expect("validated non-negative schema version"))
            }
            Some(v) => Err(StoreError::InvalidInput(format!(
                "unsupported database schema version {v} (expected 0..={LATEST_SCHEMA_VERSION})"
            ))),
            None => Err(StoreError::NotFound {
                table: "schema_migration",
                id: "current".to_owned(),
            }),
        }
    }

    pub async fn connect_memory() -> StoreResult<Self> {
        Self::open(&StoreConfig::memory()).await
    }

    pub async fn connect_surrealkv(path: impl AsRef<Path>) -> StoreResult<Self> {
        Self::open(&StoreConfig::surrealkv(path.as_ref())).await
    }

    pub async fn shutdown(self) -> StoreResult<()> {
        self.db.shutdown().await?;
        Ok(())
    }

    async fn load_download_lifecycle(
        &self,
        download_id: &str,
    ) -> StoreResult<Option<DownloadLifecycle>> {
        let mut response = self
            .db
            .query("SELECT state, imported FROM ONLY type::record('download', $id)")
            .bind(("id", download_id.to_owned()))
            .await?
            .check()?;
        let row: Option<DownloadLifecycleRow> = response.take(0)?;
        row.map(|r| {
            let state = download_state_from_str(&r.state)?;
            Ok(DownloadLifecycle::from_persisted(state, r.imported))
        })
        .transpose()
    }

    pub async fn upsert_title(&self, title: &Title) -> StoreResult<Title> {
        let external_ids = serde_json::to_value(&title.external_ids)?;
        let mut response = self
            .db
            .query(
                "UPSERT type::record('title', $id) SET \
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
                    added_at = $added_at \
                 RETURN AFTER",
            )
            .bind(("id", title.id.clone()))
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
            .await?
            .check()?;

        let row: Option<TitleRow> = response.take(0)?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "title",
            id: title.id.clone(),
        })?
        .into_domain()
    }

    pub async fn advance_title_aired_episode_count(
        &self,
        title_id: &str,
        aired_episode_count: u32,
    ) -> StoreResult<bool> {
        let mut response = self
            .db
            .query(
                "UPDATE type::record('title', $id) \
                 SET aired_episode_count = $aired_episode_count \
                 WHERE aired_episode_count IS NONE OR aired_episode_count < $aired_episode_count \
                 RETURN AFTER",
            )
            .bind(("id", title_id.to_owned()))
            .bind(("aired_episode_count", i64::from(aired_episode_count)))
            .await?
            .check()?;
        let rows: Vec<TitleRow> = response.take(0)?;
        Ok(!rows.is_empty())
    }

    pub async fn get_title(&self, id: &str) -> StoreResult<Option<Title>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('title', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<TitleRow> = response.take(0)?;
        row.map(TitleRow::into_domain).transpose()
    }

    pub async fn upsert_season(&self, season: &Season) -> StoreResult<Season> {
        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $t = type::record('title', $title_id); \
                 IF (SELECT VALUE id FROM ONLY $t) = NONE { \
                    THROW 'title not found'; \
                 }; \
                 LET $s = type::record('season', $id); \
                 LET $row = (UPSERT ONLY $s SET \
                    title_id = $title_id, \
                    season_number = $season_number, \
                    monitored = $monitored \
                 RETURN AFTER); \
                 DELETE has_season WHERE out = $s AND in != $t; \
                 IF array::len(SELECT VALUE id FROM has_season WHERE in = $t AND out = $s) = 0 { \
                    RELATE $t->has_season->$s; \
                 }; \
                 RETURN $row; \
                 COMMIT TRANSACTION;",
            )
            .bind(("id", season.id.clone()))
            .bind(("title_id", season.title_id.clone()))
            .bind(("season_number", i64::from(season.season_number)))
            .bind(("monitored", season.monitored))
            .await?
            .check()?;

        let row: Option<SeasonRow> = response.take(txn_return_index(&response))?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "season",
            id: season.id.clone(),
        })?
        .into_domain()
    }

    pub async fn upsert_episode(&self, season_id: &str, episode: &Episode) -> StoreResult<Episode> {
        let air_date = episode.air_date.map(|d| d.format("%Y-%m-%d").to_string());
        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $s = type::record('season', $season_id); \
                 IF (SELECT VALUE id FROM ONLY $s) = NONE { \
                    THROW 'season not found'; \
                 }; \
                 LET $e = type::record('episode', $id); \
                 LET $row = (UPSERT ONLY $e SET \
                    title_id = $title_id, \
                    season_number = $season_number, \
                    episode_number = $episode_number, \
                    absolute_number = $absolute_number, \
                    name = $name, \
                    air_date = $air_date, \
                    monitored = $monitored, \
                    canon_status = $canon_status \
                 RETURN AFTER); \
                 DELETE has_episode WHERE out = $e AND in != $s; \
                 IF array::len(SELECT VALUE id FROM has_episode WHERE in = $s AND out = $e) = 0 { \
                    RELATE $s->has_episode->$e; \
                 }; \
                 RETURN $row; \
                 COMMIT TRANSACTION;",
            )
            .bind(("season_id", season_id.to_owned()))
            .bind(("id", episode.id.clone()))
            .bind(("title_id", episode.title_id.clone()))
            .bind(("season_number", i64::from(episode.season_number)))
            .bind(("episode_number", i64::from(episode.episode_number)))
            .bind(("absolute_number", episode.absolute_number.map(i64::from)))
            .bind(("name", episode.name.clone()))
            .bind(("air_date", air_date))
            .bind(("monitored", episode.monitored))
            .bind((
                "canon_status",
                canon_status_to_str(episode.canon_status).to_owned(),
            ))
            .await?
            .check()?;

        let row: Option<EpisodeRow> = response.take(txn_return_index(&response))?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "episode",
            id: episode.id.clone(),
        })?
        .into_domain()
    }

    pub async fn upsert_indexer(&self, indexer: &IndexerRecord) -> StoreResult<IndexerRecord> {
        let mut response = self
            .db
            .query(
                "UPSERT type::record('indexer', $id) SET \
                    name = $name, \
                    definition = $definition, \
                    enabled = $enabled, \
                    priority = $priority, \
                    settings = $settings, \
                    backoff_until = $backoff_until, \
                    last_error = $last_error \
                 RETURN AFTER",
            )
            .bind(("id", indexer.id.clone()))
            .bind(("name", indexer.name.clone()))
            .bind(("definition", indexer.definition.clone()))
            .bind(("enabled", indexer.enabled))
            .bind(("priority", i64::from(indexer.priority)))
            .bind(("settings", indexer.settings.clone()))
            .bind(("backoff_until", indexer.backoff_until.map(Datetime::from)))
            .bind(("last_error", indexer.last_error.clone()))
            .await?
            .check()?;

        let row: Option<IndexerRow> = response.take(0)?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "indexer",
            id: indexer.id.clone(),
        })?
        .into_record()
    }

    pub async fn upsert_profile(&self, profile: &ProfileRecord) -> StoreResult<ProfileRecord> {
        let mut response = self
            .db
            .query(
                "UPSERT type::record('profile', $id) SET \
                    name = $name, \
                    kind = $kind, \
                    cutoff_score = $cutoff_score, \
                    upgrade_allowed = $upgrade_allowed, \
                    required_subtitle_languages = $required_subtitle_languages, \
                    config = $config \
                 RETURN AFTER",
            )
            .bind(("id", profile.id.clone()))
            .bind(("name", profile.name.clone()))
            .bind(("kind", media_kind_to_str(profile.kind).to_owned()))
            .bind(("cutoff_score", i64::from(profile.cutoff_score)))
            .bind(("upgrade_allowed", profile.upgrade_allowed))
            .bind((
                "required_subtitle_languages",
                profile.required_subtitle_languages.clone(),
            ))
            .bind(("config", profile.config.clone()))
            .await?
            .check()?;

        let row: Option<ProfileRow> = response.take(0)?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "profile",
            id: profile.id.clone(),
        })?
        .into_record()
    }

    pub async fn get_profile(&self, id: &str) -> StoreResult<Option<ProfileRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('profile', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<ProfileRow> = response.take(0)?;
        row.map(ProfileRow::into_record).transpose()
    }

    pub async fn upsert_rule_pack(&self, pack: &RulePackRecord) -> StoreResult<RulePackRecord> {
        let mut response = self
            .db
            .query(
                "UPSERT type::record('rule_pack', $id) SET \
                    name = $name, \
                    version = $version, \
                    enabled = $enabled, \
                    rego_source = $rego_source, \
                    updated_at = $updated_at \
                 RETURN AFTER",
            )
            .bind(("id", pack.id.clone()))
            .bind(("name", pack.name.clone()))
            .bind(("version", pack.version.clone()))
            .bind(("enabled", pack.enabled))
            .bind(("rego_source", pack.rego_source.clone()))
            .bind(("updated_at", Datetime::from(pack.updated_at)))
            .await?
            .check()?;

        let row: Option<RulePackRow> = response.take(0)?;
        Ok(row
            .ok_or_else(|| StoreError::NotFound {
                table: "rule_pack",
                id: pack.id.clone(),
            })?
            .into_record())
    }

    pub async fn get_rule_pack(&self, id: &str) -> StoreResult<Option<RulePackRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('rule_pack', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<RulePackRow> = response.take(0)?;
        Ok(row.map(RulePackRow::into_record))
    }

    pub async fn record_release_evaluation(
        &self,
        release_id: &str,
        release: &IndexerRelease,
        parsed: Option<&ParsedRelease>,
        target: &MediaTarget,
        decision: &PolicyDecision,
    ) -> StoreResult<()> {
        let row =
            ReleaseEvaluationBindRow::from_parts(release_id, release, parsed, target, decision)?;
        self.record_release_evaluation_rows(vec![row]).await
    }

    pub async fn record_release_evaluations_batch(
        &self,
        items: &[ReleaseEvaluationInput],
    ) -> StoreResult<()> {
        if items.is_empty() {
            return Ok(());
        }
        let rows = items
            .iter()
            .map(|item| {
                ReleaseEvaluationBindRow::from_parts(
                    &item.release_id,
                    &item.release,
                    item.parsed.as_ref(),
                    &item.target,
                    &item.decision,
                )
            })
            .collect::<StoreResult<Vec<_>>>()?;
        self.record_release_evaluation_rows(rows).await
    }

    async fn record_release_evaluation_rows(
        &self,
        rows: Vec<ReleaseEvaluationBindRow>,
    ) -> StoreResult<()> {
        self.db
            .query(
                "BEGIN TRANSACTION; \
                 FOR $item IN $items { \
                    LET $rel = type::record('release', $item.release_id); \
                    LET $target = $item.target; \
                    UPSERT $rel SET \
                        guid = $item.guid, \
                        indexer_id = $item.indexer_id, \
                        title = $item.title, \
                        download_url = $item.download_url, \
                        magnet_uri = $item.magnet_uri, \
                        info_hash = $item.info_hash, \
                        size_bytes = $item.size_bytes, \
                        seeders = $item.seeders, \
                        leechers = $item.leechers, \
                        published_at = $item.published_at, \
                        categories = $item.categories, \
                        parsed = $item.parsed; \
                    DELETE evaluated_for WHERE in = $rel AND out = $target; \
                    RELATE $rel->evaluated_for->$target SET \
                        accepted = $item.accepted, \
                        score = $item.score, \
                        matched_rules = $item.matched_rules, \
                        rejections = $item.rejections, \
                        evaluated_at = time::now(); \
                 }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("items", rows))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn grab_release_atomic(
        &self,
        release_id: &str,
        target: &MediaTarget,
        download: &DownloadItem,
        payload: JsonValue,
    ) -> StoreResult<(DownloadItem, EventRecord)> {
        let _guard = self.write_lock.lock().await;
        let current = self.load_download_lifecycle(&download.id).await?;
        let next = transition_grab(current, download.state)?;
        let expected_state =
            current.map(|c| download_state_to_str(c.to_persisted().state).to_owned());
        let expected_imported = current.map(|c| c.to_persisted().imported);

        let total_bytes = i64::try_from(download.total_bytes).map_err(|_| {
            StoreError::InvalidInput(format!("total_bytes overflow: {}", download.total_bytes))
        })?;
        let downloaded_bytes = i64::try_from(download.downloaded_bytes).map_err(|_| {
            StoreError::InvalidInput(format!(
                "downloaded_bytes overflow: {}",
                download.downloaded_bytes
            ))
        })?;
        let target_rec = RecordId::new(target.table(), target.id().to_owned());

        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $rel = type::record('release', $release_id); \
                 IF (SELECT VALUE id FROM ONLY $rel) = NONE { \
                    THROW 'release not found'; \
                 }; \
                 IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'grab target not found'; \
                 }; \
                 LET $dl = type::record('download', $download_id); \
                 LET $existing_dl = (SELECT state, imported FROM ONLY $dl); \
                 IF $expected_state IS NONE AND $existing_dl != NONE { \
                    THROW 'concurrent download lifecycle conflict'; \
                 }; \
                 IF $expected_state IS NOT NONE AND ($existing_dl = NONE OR $existing_dl.state != $expected_state OR $existing_dl.imported != $expected_imported) { \
                    THROW 'concurrent download lifecycle conflict'; \
                 }; \
                 LET $dl_row = (UPSERT ONLY $dl SET \
                    protocol = $protocol, \
                    name = $name, \
                    state = $state, \
                    progress_bps = $progress_bps, \
                    total_bytes = $total_bytes, \
                    downloaded_bytes = $downloaded_bytes, \
                    output_path = $output_path, \
                    error = $error, \
                    imported = $imported, \
                    updated_at = time::now() \
                 RETURN AFTER); \
                 DELETE grabbed_as WHERE out = $dl AND in != $rel; \
                 IF array::len(SELECT VALUE id FROM grabbed_as WHERE in = $rel AND out = $dl) = 0 { \
                    RELATE $rel->grabbed_as->$dl SET grabbed_at = time::now(); \
                 }; \
                 DELETE grabbed_for WHERE in = $dl AND out != $target; \
                 IF array::len(SELECT VALUE id FROM grabbed_for WHERE in = $dl AND out = $target) = 0 { \
                    RELATE $dl->grabbed_for->$target; \
                 }; \
                 LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
                 LET $ev = (CREATE ONLY event_log SET \
                    seq = $counter.seq, \
                    event_type = 'release.grabbed', \
                    entity_id = $download_id, \
                    payload = $payload, \
                    occurred_at = time::now() \
                 RETURN AFTER); \
                 RETURN { download: $dl_row, event: $ev }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("release_id", release_id.to_owned()))
            .bind(("target", target_rec))
            .bind(("download_id", download.id.clone()))
            .bind(("expected_state", expected_state))
            .bind(("expected_imported", expected_imported))
            .bind(("protocol", download_protocol_to_str(download.protocol).to_owned()))
            .bind(("name", download.name.clone()))
            .bind(("state", download_state_to_str(next.state).to_owned()))
            .bind(("imported", next.imported))
            .bind(("progress_bps", i64::from(download.progress_bps)))
            .bind(("total_bytes", total_bytes))
            .bind(("downloaded_bytes", downloaded_bytes))
            .bind(("output_path", download.output_path.clone()))
            .bind(("error", download.error.clone()))
            .bind(("payload", payload))
            .await?
            .check()?;

        let ret = txn_return_index(&response);
        let dl_row: Option<DownloadRow> = response.take((ret, "download"))?;
        let ev_row: Option<EventLogRow> = response.take((ret, "event"))?;
        let dl = dl_row
            .ok_or_else(|| StoreError::NotFound {
                table: "download",
                id: download.id.clone(),
            })?
            .into_domain()?;
        let ev = ev_row
            .ok_or_else(|| StoreError::Database("missing committed event_log row".to_owned()))?
            .into_record()?;
        Ok((dl, ev))
    }

    pub async fn update_download_state_atomic(
        &self,
        download_id: &str,
        update: &DownloadStateUpdate,
    ) -> StoreResult<(DownloadItem, EventRecord)> {
        let _guard = self.write_lock.lock().await;
        let current = self
            .load_download_lifecycle(download_id)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                table: "download",
                id: download_id.to_owned(),
            })?;
        let next = transition_progress(current, update.state)?;

        let downloaded_i64 = i64::try_from(update.downloaded_bytes).map_err(|_| {
            StoreError::InvalidInput(format!(
                "downloaded_bytes overflow: {}",
                update.downloaded_bytes
            ))
        })?;

        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $dl = type::record('download', $download_id); \
                 LET $existing_dl = (SELECT state, imported FROM ONLY $dl); \
                 IF $existing_dl = NONE { \
                    THROW 'download not found'; \
                 }; \
                 IF $existing_dl.state != $expected_state OR $existing_dl.imported != $expected_imported { \
                    THROW 'concurrent download lifecycle conflict'; \
                 }; \
                 LET $dl_row = (UPDATE ONLY $dl SET \
                    state = $state, \
                    imported = $imported, \
                    progress_bps = $progress_bps, \
                    downloaded_bytes = $downloaded_bytes, \
                    output_path = $output_path, \
                    error = $error, \
                    updated_at = time::now() \
                 RETURN AFTER); \
                 LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
                 LET $ev = (CREATE ONLY event_log SET \
                    seq = $counter.seq, \
                    event_type = $event_type, \
                    entity_id = $download_id, \
                    payload = $payload, \
                    occurred_at = time::now() \
                 RETURN AFTER); \
                 RETURN { download: $dl_row, event: $ev }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("download_id", download_id.to_owned()))
            .bind((
                "expected_state",
                download_state_to_str(current.to_persisted().state).to_owned(),
            ))
            .bind(("expected_imported", current.to_persisted().imported))
            .bind(("state", download_state_to_str(next.state).to_owned()))
            .bind(("imported", next.imported))
            .bind(("progress_bps", i64::from(update.progress_bps)))
            .bind(("downloaded_bytes", downloaded_i64))
            .bind(("output_path", update.output_path.clone()))
            .bind(("error", update.error.clone()))
            .bind(("event_type", update.event_type.clone()))
            .bind(("payload", update.payload.clone()))
            .await?
            .check()?;

        let ret = txn_return_index(&response);
        let dl_row: Option<DownloadRow> = response.take((ret, "download"))?;
        let ev_row: Option<EventLogRow> = response.take((ret, "event"))?;
        let dl = dl_row
            .ok_or_else(|| StoreError::NotFound {
                table: "download",
                id: download_id.to_owned(),
            })?
            .into_domain()?;
        let ev = ev_row
            .ok_or_else(|| StoreError::Database("missing committed event_log row".to_owned()))?
            .into_record()?;
        Ok((dl, ev))
    }

    pub async fn get_download(&self, download_id: &str) -> StoreResult<Option<DownloadItem>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('download', $id)")
            .bind(("id", download_id.to_owned()))
            .await?
            .check()?;
        let row: Option<DownloadRow> = response.take(0)?;
        row.map(DownloadRow::into_domain).transpose()
    }

    pub async fn list_downloads(&self) -> StoreResult<Vec<DownloadItem>> {
        let mut response = self
            .db
            .query("SELECT * FROM download ORDER BY updated_at ASC")
            .await?
            .check()?;
        let rows: Vec<DownloadRow> = response.take(0)?;
        rows.into_iter().map(DownloadRow::into_domain).collect()
    }

    pub async fn get_download_checkpoint(
        &self,
        download_id: &str,
    ) -> StoreResult<Option<DownloadCheckpoint>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('download', $id)")
            .bind(("id", download_id.to_owned()))
            .await?
            .check()?;
        let row: Option<DownloadCheckpointRow> = response.take(0)?;
        row.map(DownloadCheckpointRow::into_checkpoint).transpose()
    }

    pub async fn list_download_checkpoints(&self) -> StoreResult<Vec<DownloadCheckpoint>> {
        let mut response = self
            .db
            .query("SELECT * FROM download ORDER BY updated_at ASC")
            .await?
            .check()?;
        let rows: Vec<DownloadCheckpointRow> = response.take(0)?;
        rows.into_iter()
            .map(DownloadCheckpointRow::into_checkpoint)
            .collect()
    }

    pub async fn upsert_download_checkpoint_atomic(
        &self,
        checkpoint: &DownloadCheckpoint,
        release_link: Option<(&str, &MediaTarget)>,
        event: Option<(&str, JsonValue)>,
    ) -> StoreResult<(DownloadCheckpoint, Option<EventRecord>)> {
        self.upsert_download_checkpoint_inner(checkpoint, release_link, event, false)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                table: "download",
                id: checkpoint.item.id.clone(),
            })
    }

    pub async fn update_existing_download_checkpoint_atomic(
        &self,
        checkpoint: &DownloadCheckpoint,
        event: Option<(&str, JsonValue)>,
    ) -> StoreResult<Option<(DownloadCheckpoint, Option<EventRecord>)>> {
        self.upsert_download_checkpoint_inner(checkpoint, None, event, true)
            .await
    }

    async fn upsert_download_checkpoint_inner(
        &self,
        checkpoint: &DownloadCheckpoint,
        release_link: Option<(&str, &MediaTarget)>,
        event: Option<(&str, JsonValue)>,
        require_existing: bool,
    ) -> StoreResult<Option<(DownloadCheckpoint, Option<EventRecord>)>> {
        let _guard = self.write_lock.lock().await;
        let current = self.load_download_lifecycle(&checkpoint.item.id).await?;
        let next = match current {
            None => {
                if require_existing {
                    return Ok(None);
                }
                if checkpoint.imported {
                    return Err(StoreError::InvalidInput(
                        "cannot create a download checkpoint already marked imported".to_owned(),
                    ));
                }
                transition_grab(None, checkpoint.item.state)?
            }
            Some(existing) => {
                if checkpoint.imported && !existing.to_persisted().imported {
                    transition_import(existing)?
                } else {
                    transition_progress(existing, checkpoint.item.state)?
                }
            }
        };

        let expected_state =
            current.map(|c| download_state_to_str(c.to_persisted().state).to_owned());
        let expected_imported = current.map(|c| c.to_persisted().imported);

        let total_bytes = i64::try_from(checkpoint.item.total_bytes).map_err(|_| {
            StoreError::InvalidInput(format!(
                "total_bytes overflow: {}",
                checkpoint.item.total_bytes
            ))
        })?;
        let downloaded_bytes = i64::try_from(checkpoint.item.downloaded_bytes).map_err(|_| {
            StoreError::InvalidInput(format!(
                "downloaded_bytes overflow: {}",
                checkpoint.item.downloaded_bytes
            ))
        })?;
        let release_id = release_link.map(|(rid, _)| rid.to_owned());
        let target_rec =
            release_link.map(|(_, target)| RecordId::new(target.table(), target.id().to_owned()));

        let query = if event.is_some() {
            "BEGIN TRANSACTION; \
             LET $dl = type::record('download', $download_id); \
             LET $existing_dl = (SELECT state, imported FROM ONLY $dl); \
             IF $require_existing AND $existing_dl = NONE { \
                THROW 'download_removed'; \
             }; \
             IF $expected_state IS NONE AND $existing_dl != NONE { \
                THROW 'concurrent download lifecycle conflict'; \
             }; \
             IF $expected_state IS NOT NONE AND ($existing_dl = NONE OR $existing_dl.state != $expected_state OR $existing_dl.imported != $expected_imported) { \
                THROW 'concurrent download lifecycle conflict'; \
             }; \
             IF $release_id IS NOT NONE { \
                LET $rel = type::record('release', $release_id); \
                IF (SELECT VALUE id FROM ONLY $rel) = NONE { \
                    THROW 'release not found'; \
                }; \
                IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'grab target not found'; \
                }; \
             }; \
             LET $dl_row = (UPSERT ONLY $dl SET \
                protocol = $protocol, \
                name = $name, \
                state = $state, \
                progress_bps = $progress_bps, \
                total_bytes = $total_bytes, \
                downloaded_bytes = $downloaded_bytes, \
                output_path = $output_path, \
                error = $error, \
                imported = $imported, \
                external_id = $external_id, \
                orchestrator_state = $orchestrator_state, \
                failure_cause = $failure_cause, \
                request = $request, \
                rerouted_from = $rerouted_from, \
                updated_at = time::now() \
             RETURN AFTER); \
             IF $release_id IS NOT NONE { \
                LET $rel = type::record('release', $release_id); \
                DELETE grabbed_as WHERE out = $dl AND in != $rel; \
                IF array::len(SELECT VALUE id FROM grabbed_as WHERE in = $rel AND out = $dl) = 0 { \
                    RELATE $rel->grabbed_as->$dl SET grabbed_at = time::now(); \
                }; \
                DELETE grabbed_for WHERE in = $dl AND out != $target; \
                IF array::len(SELECT VALUE id FROM grabbed_for WHERE in = $dl AND out = $target) = 0 { \
                    RELATE $dl->grabbed_for->$target; \
                }; \
             }; \
             LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
             LET $ev = (CREATE ONLY event_log SET \
                seq = $counter.seq, \
                event_type = $event_type, \
                entity_id = $download_id, \
                payload = $event_payload, \
                occurred_at = time::now() \
             RETURN AFTER); \
             RETURN { download: $dl_row, event: $ev }; \
             COMMIT TRANSACTION;"
        } else {
            "BEGIN TRANSACTION; \
             LET $dl = type::record('download', $download_id); \
             LET $existing_dl = (SELECT state, imported FROM ONLY $dl); \
             IF $require_existing AND $existing_dl = NONE { \
                THROW 'download_removed'; \
             }; \
             IF $expected_state IS NONE AND $existing_dl != NONE { \
                THROW 'concurrent download lifecycle conflict'; \
             }; \
             IF $expected_state IS NOT NONE AND ($existing_dl = NONE OR $existing_dl.state != $expected_state OR $existing_dl.imported != $expected_imported) { \
                THROW 'concurrent download lifecycle conflict'; \
             }; \
             IF $release_id IS NOT NONE { \
                LET $rel = type::record('release', $release_id); \
                IF (SELECT VALUE id FROM ONLY $rel) = NONE { \
                    THROW 'release not found'; \
                }; \
                IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'grab target not found'; \
                }; \
             }; \
             LET $dl_row = (UPSERT ONLY $dl SET \
                protocol = $protocol, \
                name = $name, \
                state = $state, \
                progress_bps = $progress_bps, \
                total_bytes = $total_bytes, \
                downloaded_bytes = $downloaded_bytes, \
                output_path = $output_path, \
                error = $error, \
                imported = $imported, \
                external_id = $external_id, \
                orchestrator_state = $orchestrator_state, \
                failure_cause = $failure_cause, \
                request = $request, \
                rerouted_from = $rerouted_from, \
                updated_at = time::now() \
             RETURN AFTER); \
             IF $release_id IS NOT NONE { \
                LET $rel = type::record('release', $release_id); \
                DELETE grabbed_as WHERE out = $dl AND in != $rel; \
                IF array::len(SELECT VALUE id FROM grabbed_as WHERE in = $rel AND out = $dl) = 0 { \
                    RELATE $rel->grabbed_as->$dl SET grabbed_at = time::now(); \
                }; \
                DELETE grabbed_for WHERE in = $dl AND out != $target; \
                IF array::len(SELECT VALUE id FROM grabbed_for WHERE in = $dl AND out = $target) = 0 { \
                    RELATE $dl->grabbed_for->$target; \
                }; \
             }; \
             RETURN { download: $dl_row }; \
             COMMIT TRANSACTION;"
        };

        let mut builder = self
            .db
            .query(query)
            .bind(("download_id", checkpoint.item.id.clone()))
            .bind(("require_existing", require_existing))
            .bind(("expected_state", expected_state))
            .bind(("expected_imported", expected_imported))
            .bind(("release_id", release_id))
            .bind(("target", target_rec))
            .bind((
                "protocol",
                download_protocol_to_str(checkpoint.item.protocol).to_owned(),
            ))
            .bind(("name", checkpoint.item.name.clone()))
            .bind(("state", download_state_to_str(next.state).to_owned()))
            .bind(("imported", next.imported))
            .bind(("progress_bps", i64::from(checkpoint.item.progress_bps)))
            .bind(("total_bytes", total_bytes))
            .bind(("downloaded_bytes", downloaded_bytes))
            .bind(("output_path", checkpoint.item.output_path.clone()))
            .bind(("error", checkpoint.item.error.clone()))
            .bind(("external_id", checkpoint.external_id.clone()))
            .bind(("orchestrator_state", checkpoint.orchestrator_state.clone()))
            .bind(("failure_cause", checkpoint.failure_cause.clone()))
            .bind(("request", checkpoint.request.clone()))
            .bind((
                "rerouted_from",
                checkpoint
                    .rerouted_from
                    .map(|p| download_protocol_to_str(p).to_owned()),
            ));

        let has_event = if let Some((event_type, event_payload)) = event {
            builder = builder
                .bind(("event_type", event_type.to_owned()))
                .bind(("event_payload", event_payload));
            true
        } else {
            false
        };

        let mut response = match builder.await {
            Ok(resp) => match resp.check() {
                Ok(checked) => checked,
                Err(err) if require_existing && err.to_string().contains("download_removed") => {
                    return Ok(None);
                }
                Err(err) => return Err(StoreError::Database(err.to_string())),
            },
            Err(err) if require_existing && err.to_string().contains("download_removed") => {
                return Ok(None);
            }
            Err(err) => return Err(StoreError::Database(err.to_string())),
        };

        let ret = txn_return_index(&response);
        let dl_row: Option<DownloadCheckpointRow> = response.take((ret, "download"))?;
        let ev_row: Option<EventLogRow> = if has_event {
            response.take((ret, "event"))?
        } else {
            None
        };
        let saved = dl_row
            .ok_or_else(|| StoreError::NotFound {
                table: "download",
                id: checkpoint.item.id.clone(),
            })?
            .into_checkpoint()?;
        let ev = ev_row.map(EventLogRow::into_record).transpose()?;
        Ok(Some((saved, ev)))
    }

    pub async fn import_media_file_atomic(
        &self,
        target: &MediaTarget,
        download_id: Option<&str>,
        media_file: &MediaFile,
        required_subtitle_languages: &[String],
    ) -> StoreResult<(MediaFile, EventRecord)> {
        self.import_media_file_atomic_with_job(
            target,
            download_id,
            media_file,
            required_subtitle_languages,
            None,
        )
        .await
    }

    pub async fn import_media_file_atomic_with_job(
        &self,
        target: &MediaTarget,
        download_id: Option<&str>,
        media_file: &MediaFile,
        required_subtitle_languages: &[String],
        import_job_id: Option<&str>,
    ) -> StoreResult<(MediaFile, EventRecord)> {
        let _guard = self.write_lock.lock().await;
        let (dl_transition, expected_dl_state, expected_dl_imported) = match download_id {
            Some(dl_id) => match self.load_download_lifecycle(dl_id).await? {
                Some(current) => (
                    Some(transition_import(current)?),
                    Some(download_state_to_str(current.to_persisted().state).to_owned()),
                    Some(current.to_persisted().imported),
                ),
                None => (None, None, None),
            },
            None => (None, None, None),
        };
        let dl_state_str = dl_transition.map(|t| download_state_to_str(t.state).to_owned());

        let size_bytes = i64::try_from(media_file.size_bytes).map_err(|_| {
            StoreError::InvalidInput(format!("size_bytes overflow: {}", media_file.size_bytes))
        })?;
        let probe_json = serde_json::to_value(&media_file.probe)?;
        let target_rec = RecordId::new(target.table(), target.id().to_owned());
        let payload = json!({
            "media_file_id": media_file.id,
            "target_table": target.table(),
            "target_id": target.id(),
            "download_id": download_id,
            "path": media_file.path,
            "jellyfin_item_id": media_file.jellyfin_item_id,
        });

        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'import target not found'; \
                 }; \
                 LET $mf = type::record('media_file', $media_file_id); \
                 LET $existing = (SELECT ready_emitted, required_subtitle_languages FROM ONLY $mf); \
                 LET $added_required = IF $existing != NONE { \
                    array::complement($required_subtitle_languages, $existing.required_subtitle_languages ?? []) \
                 } ELSE { \
                    [] \
                 }; \
                 LET $next_ready_emitted = IF $existing != NONE AND array::len($added_required) = 0 { \
                    $existing.ready_emitted ?? false \
                 } ELSE { \
                    false \
                 }; \
                 LET $mf_row = (UPSERT ONLY $mf SET \
                    path = $path, \
                    size_bytes = $size_bytes, \
                    crc32 = $crc32, \
                    jellyfin_item_id = $jellyfin_item_id, \
                    import_job_id = $import_job_id, \
                    probe = $probe, \
                    required_subtitle_languages = $required_subtitle_languages, \
                    ready_emitted = $next_ready_emitted, \
                    imported_at = $imported_at \
                 RETURN AFTER); \
                 IF array::len(SELECT VALUE id FROM backed_by WHERE in = $target AND out = $mf) = 0 { \
                    RELATE $target->backed_by->$mf; \
                 }; \
                 LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
                 IF $download_id IS NOT NONE { \
                    LET $dl = type::record('download', $download_id); \
                    LET $existing_dl = (SELECT state, imported FROM ONLY $dl); \
                    IF $existing_dl = NONE { \
                        THROW 'download not found'; \
                    }; \
                    IF $existing_dl.state != $expected_dl_state OR $existing_dl.imported != $expected_dl_imported { \
                        THROW 'concurrent download lifecycle conflict'; \
                    }; \
                    IF array::len(SELECT VALUE id FROM grabbed_for WHERE in = $dl AND out = $target) = 0 { \
                        THROW 'download not grabbed for import target'; \
                    }; \
                    UPDATE $dl SET imported = true, state = $dl_state, updated_at = time::now(); \
                    IF array::len(SELECT VALUE id FROM imported_as WHERE in = $dl AND out = $mf) = 0 { \
                        RELATE $dl->imported_as->$mf SET imported_at = time::now(); \
                    }; \
                 }; \
                 LET $ev = (CREATE ONLY event_log SET \
                    seq = $counter.seq, \
                    event_type = 'library.imported', \
                    entity_id = $media_file_id, \
                    payload = $payload, \
                    occurred_at = time::now() \
                 RETURN AFTER); \
                 RETURN { media_file: $mf_row, event: $ev }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("target", target_rec))
            .bind(("download_id", download_id.map(str::to_owned)))
            .bind(("expected_dl_state", expected_dl_state))
            .bind(("expected_dl_imported", expected_dl_imported))
            .bind(("dl_state", dl_state_str))
            .bind(("media_file_id", media_file.id.clone()))
            .bind(("path", media_file.path.clone()))
            .bind(("size_bytes", size_bytes))
            .bind(("crc32", media_file.crc32.map(i64::from)))
            .bind(("jellyfin_item_id", media_file.jellyfin_item_id.clone()))
            .bind(("import_job_id", import_job_id.map(str::to_owned)))
            .bind(("probe", probe_json))
            .bind((
                "required_subtitle_languages",
                required_subtitle_languages.to_vec(),
            ))
            .bind(("imported_at", Datetime::from(media_file.imported_at)))
            .bind(("payload", payload))
            .await?
            .check()?;

        let ret = txn_return_index(&response);
        let mf_row: Option<MediaFileRow> = response.take((ret, "media_file"))?;
        let ev_row: Option<EventLogRow> = response.take((ret, "event"))?;
        let mf = mf_row
            .ok_or_else(|| StoreError::NotFound {
                table: "media_file",
                id: media_file.id.clone(),
            })?
            .into_domain()?;
        let ev = ev_row
            .ok_or_else(|| StoreError::Database("missing committed event_log row".to_owned()))?
            .into_record()?;
        Ok((mf, ev))
    }

    pub async fn upsert_subtitle_file(&self, subtitle: &SubtitleFile) -> StoreResult<SubtitleFile> {
        let _guard = self.write_lock.lock().await;
        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $mf = type::record('media_file', $media_file_id); \
                 IF (SELECT VALUE id FROM ONLY $mf) = NONE { \
                    THROW 'media_file not found'; \
                 }; \
                 LET $sub = type::record('subtitle_file', $id); \
                 LET $row = (UPSERT ONLY $sub SET \
                    media_file_id = $media_file_id, \
                    language = $language, \
                    path = $path, \
                    source = $source, \
                    verified = $verified, \
                    synced = $synced \
                 RETURN AFTER); \
                 DELETE has_subtitle WHERE out = $sub AND in != $mf; \
                 IF array::len(SELECT VALUE id FROM has_subtitle WHERE in = $mf AND out = $sub) = 0 { \
                    RELATE $mf->has_subtitle->$sub; \
                 }; \
                 RETURN $row; \
                 COMMIT TRANSACTION;",
            )
            .bind(("id", subtitle.id.clone()))
            .bind(("media_file_id", subtitle.media_file_id.clone()))
            .bind(("language", subtitle.language.clone()))
            .bind(("path", subtitle.path.clone()))
            .bind(("source", subtitle.source.clone()))
            .bind(("verified", subtitle.verified))
            .bind(("synced", subtitle.synced))
            .await?
            .check()?;

        let row: Option<SubtitleFileRow> = response.take(txn_return_index(&response))?;
        Ok(row
            .ok_or_else(|| StoreError::NotFound {
                table: "subtitle_file",
                id: subtitle.id.clone(),
            })?
            .into_domain())
    }

    pub async fn append_event(
        &self,
        event_type: &str,
        entity_id: Option<&str>,
        payload: JsonValue,
        occurred_at: Option<DateTime<Utc>>,
    ) -> StoreResult<EventRecord> {
        let _guard = self.write_lock.lock().await;
        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
                 LET $ev = (CREATE ONLY event_log SET \
                    seq = $counter.seq, \
                    event_type = $event_type, \
                    entity_id = $entity_id, \
                    payload = $payload, \
                    occurred_at = $occurred_at \
                 RETURN AFTER); \
                 RETURN $ev; \
                 COMMIT TRANSACTION;",
            )
            .bind(("event_type", event_type.to_owned()))
            .bind(("entity_id", entity_id.map(str::to_owned)))
            .bind(("payload", payload))
            .bind((
                "occurred_at",
                Datetime::from(occurred_at.unwrap_or_else(Utc::now)),
            ))
            .await?
            .check()?;

        let row: Option<EventLogRow> = response.take(txn_return_index(&response))?;
        row.ok_or_else(|| StoreError::Database("missing committed event_log row".to_owned()))?
            .into_record()
    }

    pub async fn append_event_if_absent(
        &self,
        event_type: &str,
        entity_id: &str,
        payload: JsonValue,
        occurred_at: Option<DateTime<Utc>>,
    ) -> StoreResult<Option<EventRecord>> {
        let _guard = self.write_lock.lock().await;
        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $existing = ( \
                    SELECT VALUE seq FROM event_log \
                    WHERE event_type = $event_type AND entity_id = $entity_id \
                    LIMIT 1 \
                 ); \
                 LET $ev = IF array::len($existing) > 0 { \
                    NONE \
                 } ELSE { \
                    LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
                    CREATE ONLY event_log SET \
                        seq = $counter.seq, \
                        event_type = $event_type, \
                        entity_id = $entity_id, \
                        payload = $payload, \
                        occurred_at = $occurred_at \
                    RETURN AFTER \
                 }; \
                 RETURN $ev; \
                 COMMIT TRANSACTION;",
            )
            .bind(("event_type", event_type.to_owned()))
            .bind(("entity_id", entity_id.to_owned()))
            .bind(("payload", payload))
            .bind((
                "occurred_at",
                Datetime::from(occurred_at.unwrap_or_else(Utc::now)),
            ))
            .await?
            .check()?;

        let row: Option<EventLogRow> = response.take(txn_return_index(&response))?;
        row.map(EventLogRow::into_record).transpose()
    }

    pub async fn events_after(&self, after_seq: u64) -> StoreResult<Vec<EventRecord>> {
        events::query_events_range(&self.db, after_seq, None).await
    }

    pub async fn subscribe_events(&self, after_seq: u64) -> StoreResult<EventSubscription> {
        EventSubscription::open(self.db.clone(), after_seq).await
    }

    pub async fn grab_provenance(&self, target: &MediaTarget) -> StoreResult<GrabProvenance> {
        queries::grab_provenance(&self.db, target).await
    }

    pub async fn missing_subtitles_for_aired_episodes(
        &self,
        as_of: NaiveDate,
        title_id: Option<&str>,
    ) -> StoreResult<Vec<MissingSubtitleTarget>> {
        queries::missing_subtitles_for_aired_episodes(&self.db, as_of, title_id).await
    }

    pub async fn delete_targets(&self, scope: &DeleteScope) -> StoreResult<DeleteTargets> {
        queries::delete_targets(&self.db, scope).await
    }

    pub async fn search_titles(
        &self,
        query: &str,
        limit: usize,
    ) -> StoreResult<Vec<TitleSearchHit>> {
        queries::search_titles(&self.db, query, limit).await
    }

    pub async fn get_metadata_cache(
        &self,
        namespace: &str,
        cache_key: &str,
    ) -> StoreResult<Option<MetadataCacheEntry>> {
        let record_id = metadata_cache_record_id(namespace, cache_key);
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('metadata_cache', $id)")
            .bind(("id", record_id))
            .await?
            .check()?;
        let row: Option<MetadataCacheRow> = response.take(0)?;
        Ok(row.map(MetadataCacheRow::into_entry))
    }

    pub async fn put_metadata_cache(&self, entry: &MetadataCacheEntry) -> StoreResult<()> {
        let record_id = metadata_cache_record_id(&entry.namespace, &entry.cache_key);
        self.db
            .query(
                "UPSERT ONLY type::record('metadata_cache', $id) SET \
                    namespace = $namespace, \
                    cache_key = $cache_key, \
                    payload = $payload, \
                    cached_at = $cached_at, \
                    expires_at = $expires_at",
            )
            .bind(("id", record_id))
            .bind(("namespace", entry.namespace.clone()))
            .bind(("cache_key", entry.cache_key.clone()))
            .bind(("payload", entry.payload.clone()))
            .bind(("cached_at", Datetime::from(entry.cached_at)))
            .bind(("expires_at", Datetime::from(entry.expires_at)))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn delete_metadata_cache(&self, namespace: &str, cache_key: &str) -> StoreResult<()> {
        let record_id = metadata_cache_record_id(namespace, cache_key);
        self.db
            .query("DELETE type::record('metadata_cache', $id)")
            .bind(("id", record_id))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn purge_expired_metadata_cache(&self, now: DateTime<Utc>) -> StoreResult<u64> {
        let mut response = self
            .db
            .query("DELETE metadata_cache WHERE expires_at <= $now RETURN BEFORE")
            .bind(("now", Datetime::from(now)))
            .await?
            .check()?;
        let rows: Vec<MetadataCacheRow> = response.take(0)?;
        Ok(rows.len() as u64)
    }

    pub async fn get_media_file(&self, id: &str) -> StoreResult<Option<MediaFile>> {
        Ok(self
            .get_media_file_commit_record(id)
            .await?
            .map(|(mf, _)| mf))
    }

    pub async fn get_media_file_commit_record(
        &self,
        id: &str,
    ) -> StoreResult<Option<(MediaFile, Option<String>)>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('media_file', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<MediaFileRow> = response.take(0)?;
        row.map(MediaFileRow::into_domain_with_job).transpose()
    }

    pub async fn update_media_file_jellyfin_id(
        &self,
        media_file_id: &str,
        jellyfin_item_id: Option<&str>,
    ) -> StoreResult<MediaFile> {
        let _guard = self.write_lock.lock().await;
        let mut response = self
            .db
            .query(
                "UPDATE ONLY type::record('media_file', $id) \
                 SET jellyfin_item_id = $jellyfin_item_id \
                 RETURN AFTER",
            )
            .bind(("id", media_file_id.to_owned()))
            .bind(("jellyfin_item_id", jellyfin_item_id.map(str::to_owned)))
            .await?
            .check()?;
        let row: Option<MediaFileRow> = response.take(0)?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "media_file",
            id: media_file_id.to_owned(),
        })?
        .into_domain()
    }

    pub async fn upsert_media_file(
        &self,
        target: &MediaTarget,
        media_file: &MediaFile,
        required_subtitle_languages: &[String],
        ready_emitted: bool,
    ) -> StoreResult<MediaFile> {
        let size_bytes = i64::try_from(media_file.size_bytes).map_err(|_| {
            StoreError::InvalidInput(format!("size_bytes overflow: {}", media_file.size_bytes))
        })?;
        let probe_json = serde_json::to_value(&media_file.probe)?;
        let target_rec = RecordId::new(target.table(), target.id().to_owned());

        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'media file target not found'; \
                 }; \
                 LET $mf = type::record('media_file', $id); \
                 LET $row = (UPSERT ONLY $mf SET \
                    path = $path, \
                    size_bytes = $size_bytes, \
                    crc32 = $crc32, \
                    jellyfin_item_id = $jellyfin_item_id, \
                    probe = $probe, \
                    required_subtitle_languages = $required_subtitle_languages, \
                    ready_emitted = $ready_emitted, \
                    imported_at = $imported_at \
                 RETURN AFTER); \
                 IF array::len(SELECT VALUE id FROM backed_by WHERE in = $target AND out = $mf) = 0 { \
                    RELATE $target->backed_by->$mf; \
                 }; \
                 RETURN $row; \
                 COMMIT TRANSACTION;",
            )
            .bind(("target", target_rec))
            .bind(("id", media_file.id.clone()))
            .bind(("path", media_file.path.clone()))
            .bind(("size_bytes", size_bytes))
            .bind(("crc32", media_file.crc32.map(i64::from)))
            .bind(("jellyfin_item_id", media_file.jellyfin_item_id.clone()))
            .bind(("probe", probe_json))
            .bind((
                "required_subtitle_languages",
                required_subtitle_languages.to_vec(),
            ))
            .bind(("ready_emitted", ready_emitted))
            .bind(("imported_at", Datetime::from(media_file.imported_at)))
            .await?
            .check()?;

        let row: Option<MediaFileRow> = response.take(txn_return_index(&response))?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "media_file",
            id: media_file.id.clone(),
        })?
        .into_domain()
    }

    pub async fn upsert_import_journal(
        &self,
        record: &ImportJournalRecord,
    ) -> StoreResult<ImportJournalRecord> {
        let _guard = self.write_lock.lock().await;
        let source_size_bytes = record
            .source_size_bytes
            .map(|n| {
                i64::try_from(n).map_err(|_| {
                    StoreError::InvalidInput(format!("source_size_bytes overflow: {n}"))
                })
            })
            .transpose()?;
        let mut response = self
            .db
            .query(
                "UPSERT ONLY type::record('import_journal', $id) SET \
                    state = $state, \
                    target_table = $target_table, \
                    target_id = $target_id, \
                    download_id = $download_id, \
                    media_file_id = $media_file_id, \
                    source_path = $source_path, \
                    stage_path = $stage_path, \
                    dest_path = $dest_path, \
                    mode = $mode, \
                    source_size_bytes = $source_size_bytes, \
                    source_crc32 = $source_crc32, \
                    staged_crc32 = $staged_crc32, \
                    required_subtitle_languages = $required_subtitle_languages, \
                    error = $error, \
                    created_at = $created_at, \
                    updated_at = $updated_at \
                 RETURN AFTER",
            )
            .bind(("id", record.id.clone()))
            .bind((
                "state",
                import_journal_state_to_str(record.state).to_owned(),
            ))
            .bind(("target_table", record.target.table().to_owned()))
            .bind(("target_id", record.target.id().to_owned()))
            .bind(("download_id", record.download_id.clone()))
            .bind(("media_file_id", record.media_file_id.clone()))
            .bind(("source_path", record.source_path.clone()))
            .bind(("stage_path", record.stage_path.clone()))
            .bind(("dest_path", record.dest_path.clone()))
            .bind(("mode", import_journal_mode_to_str(record.mode).to_owned()))
            .bind(("source_size_bytes", source_size_bytes))
            .bind(("source_crc32", record.source_crc32.map(i64::from)))
            .bind(("staged_crc32", record.staged_crc32.map(i64::from)))
            .bind((
                "required_subtitle_languages",
                record.required_subtitle_languages.clone(),
            ))
            .bind(("error", record.error.clone()))
            .bind(("created_at", Datetime::from(record.created_at)))
            .bind(("updated_at", Datetime::from(record.updated_at)))
            .await?
            .check()?;
        let row: Option<ImportJournalRow> = response.take(0)?;
        row.ok_or_else(|| StoreError::NotFound {
            table: "import_journal",
            id: record.id.clone(),
        })?
        .into_record()
    }

    pub async fn link_media_file(
        &self,
        target: &MediaTarget,
        media_file_id: &str,
    ) -> StoreResult<()> {
        let target_rec = RecordId::new(target.table(), target.id().to_owned());
        self.db
            .query(
                "BEGIN TRANSACTION; \
                 LET $mf = type::record('media_file', $media_file_id); \
                 IF (SELECT VALUE id FROM ONLY $target) = NONE { \
                    THROW 'media file target not found'; \
                 }; \
                 IF (SELECT VALUE id FROM ONLY $mf) = NONE { \
                    THROW 'media_file not found'; \
                 }; \
                 IF array::len(SELECT VALUE id FROM backed_by WHERE in = $target AND out = $mf) = 0 { \
                    RELATE $target->backed_by->$mf; \
                 }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("target", target_rec))
            .bind(("media_file_id", media_file_id.to_owned()))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn upsert_history_entry(
        &self,
        entry: &HistoryEntryRecord,
    ) -> StoreResult<HistoryEntryRecord> {
        let id = if entry.id.is_empty() {
            format!("{}:{}", entry.source_app, entry.source_id)
        } else {
            entry.id.clone()
        };
        let mut response = self
            .db
            .query(
                "UPSERT type::record('history_entry', $id) SET \
                    source_app = $source_app, \
                    source_id = $source_id, \
                    event_type = $event_type, \
                    title_id = $title_id, \
                    episode_id = $episode_id, \
                    source_title = $source_title, \
                    quality = $quality, \
                    languages = $languages, \
                    custom_format_score = $custom_format_score, \
                    download_id = $download_id, \
                    occurred_at = $occurred_at, \
                    payload = $payload \
                 RETURN AFTER",
            )
            .bind(("id", id.clone()))
            .bind(("source_app", entry.source_app.clone()))
            .bind(("source_id", entry.source_id.clone()))
            .bind(("event_type", entry.event_type.clone()))
            .bind(("title_id", entry.title_id.clone()))
            .bind(("episode_id", entry.episode_id.clone()))
            .bind(("source_title", entry.source_title.clone()))
            .bind(("quality", entry.quality.clone()))
            .bind(("languages", entry.languages.clone()))
            .bind((
                "custom_format_score",
                entry.custom_format_score.map(i64::from),
            ))
            .bind(("download_id", entry.download_id.clone()))
            .bind(("occurred_at", Datetime::from(entry.occurred_at)))
            .bind(("payload", entry.payload.clone()))
            .await?
            .check()?;

        let row: Option<HistoryEntryRow> = response.take(0)?;
        row.ok_or(StoreError::NotFound {
            table: "history_entry",
            id,
        })?
        .into_record()
    }

    pub async fn get_import_journal(&self, id: &str) -> StoreResult<Option<ImportJournalRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('import_journal', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<ImportJournalRow> = response.take(0)?;
        row.map(ImportJournalRow::into_record).transpose()
    }

    pub async fn list_pending_import_journals(&self) -> StoreResult<Vec<ImportJournalRecord>> {
        let mut response = self
            .db
            .query(
                "SELECT * FROM import_journal \
                 WHERE state IN ['planned', 'staging', 'verifying', 'committing', 'aborting', 'rolling_back'] \
                 ORDER BY created_at ASC",
            )
            .await?
            .check()?;
        let rows: Vec<ImportJournalRow> = response.take(0)?;
        rows.into_iter()
            .map(ImportJournalRow::into_record)
            .collect()
    }

    pub async fn list_import_journals_for_targets(
        &self,
        title_ids: &[String],
        episode_ids: &[String],
        media_file_ids: &[String],
        download_ids: &[String],
    ) -> StoreResult<Vec<ImportJournalRecord>> {
        if title_ids.is_empty()
            && episode_ids.is_empty()
            && media_file_ids.is_empty()
            && download_ids.is_empty()
        {
            return Ok(Vec::new());
        }
        let mut response = self
            .db
            .query(
                "SELECT * FROM import_journal \
                 WHERE (target_table = 'title' AND target_id IN $title_ids) \
                    OR (target_table = 'episode' AND target_id IN $episode_ids) \
                    OR media_file_id IN $media_file_ids \
                    OR (download_id IS NOT NONE AND download_id IN $download_ids) \
                 ORDER BY created_at ASC",
            )
            .bind(("title_ids", title_ids.to_vec()))
            .bind(("episode_ids", episode_ids.to_vec()))
            .bind(("media_file_ids", media_file_ids.to_vec()))
            .bind(("download_ids", download_ids.to_vec()))
            .await?
            .check()?;
        let rows: Vec<ImportJournalRow> = response.take(0)?;
        rows.into_iter()
            .map(ImportJournalRow::into_record)
            .collect()
    }

    pub async fn delete_records_atomic(
        &self,
        records: &[RecordRef],
        event: Option<(&str, Option<&str>, JsonValue)>,
    ) -> StoreResult<Option<EventRecord>> {
        if records.is_empty() && event.is_none() {
            return Ok(None);
        }
        let mut rec_ids = Vec::with_capacity(records.len());
        for r in records {
            match r.table.as_str() {
                "title" | "season" | "episode" | "media_file" | "subtitle_file" | "download"
                | "release" | "import_journal" => {
                    rec_ids.push(RecordId::new(r.table.as_str(), r.id.clone()));
                }
                other => {
                    return Err(StoreError::InvalidInput(format!(
                        "unsupported table in delete_records_atomic: {other}"
                    )));
                }
            }
        }

        let _guard = self.write_lock.lock().await;
        let query = if event.is_some() {
            "BEGIN TRANSACTION; \
             DELETE has_season WHERE in IN $recs OR out IN $recs; \
             DELETE has_episode WHERE in IN $recs OR out IN $recs; \
             DELETE backed_by WHERE in IN $recs OR out IN $recs; \
             DELETE has_subtitle WHERE in IN $recs OR out IN $recs; \
             DELETE evaluated_for WHERE in IN $recs OR out IN $recs; \
             DELETE grabbed_as WHERE in IN $recs OR out IN $recs; \
             DELETE grabbed_for WHERE in IN $recs OR out IN $recs; \
             DELETE imported_as WHERE in IN $recs OR out IN $recs; \
             FOR $r IN $recs { DELETE $r; }; \
             LET $counter = (UPSERT ONLY event_counter:main SET seq = (seq ?? 0) + 1 RETURN AFTER); \
             LET $ev = (CREATE ONLY event_log SET \
                seq = $counter.seq, \
                event_type = $event_type, \
                entity_id = $entity_id, \
                payload = $payload, \
                occurred_at = time::now() \
             RETURN AFTER); \
             RETURN $ev; \
             COMMIT TRANSACTION;"
        } else {
            "BEGIN TRANSACTION; \
             DELETE has_season WHERE in IN $recs OR out IN $recs; \
             DELETE has_episode WHERE in IN $recs OR out IN $recs; \
             DELETE backed_by WHERE in IN $recs OR out IN $recs; \
             DELETE has_subtitle WHERE in IN $recs OR out IN $recs; \
             DELETE evaluated_for WHERE in IN $recs OR out IN $recs; \
             DELETE grabbed_as WHERE in IN $recs OR out IN $recs; \
             DELETE grabbed_for WHERE in IN $recs OR out IN $recs; \
             DELETE imported_as WHERE in IN $recs OR out IN $recs; \
             FOR $r IN $recs { DELETE $r; }; \
             RETURN NONE; \
             COMMIT TRANSACTION;"
        };

        let mut builder = self.db.query(query).bind(("recs", rec_ids));
        let has_event = if let Some((event_type, entity_id, payload)) = event {
            builder = builder
                .bind(("event_type", event_type.to_owned()))
                .bind(("entity_id", entity_id.map(str::to_owned)))
                .bind(("payload", payload));
            true
        } else {
            false
        };
        let mut response = builder.await?.check()?;
        if !has_event {
            return Ok(None);
        }
        let row: Option<EventLogRow> = response.take(txn_return_index(&response))?;
        let ev = row
            .ok_or_else(|| StoreError::Database("missing committed event_log row".to_owned()))?
            .into_record()?;
        Ok(Some(ev))
    }

    pub async fn count_history_entries(&self, source_app: Option<&str>) -> StoreResult<u64> {
        let mut response = match source_app {
            Some(app) => self
                .db
                .query(
                    "SELECT count() AS total FROM history_entry \
                         WHERE source_app = $source_app GROUP ALL",
                )
                .bind(("source_app", app.to_owned()))
                .await?
                .check()?,
            None => self
                .db
                .query("SELECT count() AS total FROM history_entry GROUP ALL")
                .await?
                .check()?,
        };
        let rows: Vec<CountRow> = response.take(0)?;
        Ok(rows
            .first()
            .and_then(|r| u64::try_from(r.total).ok())
            .unwrap_or(0))
    }

    pub async fn list_history_entries(
        &self,
        source_app: Option<&str>,
        limit: Option<usize>,
    ) -> StoreResult<Vec<HistoryEntryRecord>> {
        let limit_i64 = limit.map(|n| i64::try_from(n).unwrap_or(i64::MAX));
        let mut response = match (source_app, limit_i64) {
            (Some(app), Some(lim)) => self
                .db
                .query(
                    "SELECT * FROM history_entry \
                         WHERE source_app = $source_app \
                         ORDER BY occurred_at DESC \
                         LIMIT $limit",
                )
                .bind(("source_app", app.to_owned()))
                .bind(("limit", lim))
                .await?
                .check()?,
            (Some(app), None) => self
                .db
                .query(
                    "SELECT * FROM history_entry \
                         WHERE source_app = $source_app \
                         ORDER BY occurred_at DESC",
                )
                .bind(("source_app", app.to_owned()))
                .await?
                .check()?,
            (None, Some(lim)) => self
                .db
                .query(
                    "SELECT * FROM history_entry \
                         ORDER BY occurred_at DESC \
                         LIMIT $limit",
                )
                .bind(("limit", lim))
                .await?
                .check()?,
            (None, None) => self
                .db
                .query("SELECT * FROM history_entry ORDER BY occurred_at DESC")
                .await?
                .check()?,
        };
        let rows: Vec<HistoryEntryRow> = response.take(0)?;
        rows.into_iter().map(HistoryEntryRow::into_record).collect()
    }

    pub async fn upsert_blocklist_entry(
        &self,
        entry: &BlocklistEntryRecord,
    ) -> StoreResult<BlocklistEntryRecord> {
        let id = if entry.id.is_empty() {
            format!("{}:{}", entry.source_app, entry.source_id)
        } else {
            entry.id.clone()
        };
        let mut response = self
            .db
            .query(
                "UPSERT type::record('blocklist_entry', $id) SET \
                    source_app = $source_app, \
                    source_id = $source_id, \
                    title_id = $title_id, \
                    episode_ids = $episode_ids, \
                    source_title = $source_title, \
                    indexer = $indexer, \
                    protocol = $protocol, \
                    quality = $quality, \
                    message = $message, \
                    recorded_at = $recorded_at, \
                    payload = $payload \
                 RETURN AFTER",
            )
            .bind(("id", id.clone()))
            .bind(("source_app", entry.source_app.clone()))
            .bind(("source_id", entry.source_id.clone()))
            .bind(("title_id", entry.title_id.clone()))
            .bind(("episode_ids", entry.episode_ids.clone()))
            .bind(("source_title", entry.source_title.clone()))
            .bind(("indexer", entry.indexer.clone()))
            .bind(("protocol", entry.protocol.clone()))
            .bind(("quality", entry.quality.clone()))
            .bind(("message", entry.message.clone()))
            .bind(("recorded_at", Datetime::from(entry.recorded_at)))
            .bind(("payload", entry.payload.clone()))
            .await?
            .check()?;

        let row: Option<BlocklistEntryRow> = response.take(0)?;
        Ok(row
            .ok_or(StoreError::NotFound {
                table: "blocklist_entry",
                id,
            })?
            .into_record())
    }

    pub async fn count_blocklist_entries(&self, source_app: Option<&str>) -> StoreResult<u64> {
        let mut response = match source_app {
            Some(app) => self
                .db
                .query(
                    "SELECT count() AS total FROM blocklist_entry \
                         WHERE source_app = $source_app GROUP ALL",
                )
                .bind(("source_app", app.to_owned()))
                .await?
                .check()?,
            None => self
                .db
                .query("SELECT count() AS total FROM blocklist_entry GROUP ALL")
                .await?
                .check()?,
        };
        let rows: Vec<CountRow> = response.take(0)?;
        Ok(rows
            .first()
            .and_then(|r| u64::try_from(r.total).ok())
            .unwrap_or(0))
    }

    async fn count_table(&self, table: &'static str) -> StoreResult<u64> {
        let query = format!("SELECT count() AS total FROM {table} GROUP ALL");
        let mut response = self.db.query(query).await?.check()?;
        let rows: Vec<CountRow> = response.take(0)?;
        Ok(rows
            .first()
            .and_then(|r| u64::try_from(r.total).ok())
            .unwrap_or(0))
    }

    pub async fn count_titles(&self, kind: Option<MediaKind>) -> StoreResult<u64> {
        match kind {
            Some(k) => {
                let mut response = self
                    .db
                    .query("SELECT count() AS total FROM title WHERE kind = $kind GROUP ALL")
                    .bind(("kind", media_kind_to_str(k).to_owned()))
                    .await?
                    .check()?;
                let rows: Vec<CountRow> = response.take(0)?;
                Ok(rows
                    .first()
                    .and_then(|r| u64::try_from(r.total).ok())
                    .unwrap_or(0))
            }
            None => self.count_table("title").await,
        }
    }

    pub async fn count_episodes(&self) -> StoreResult<u64> {
        self.count_table("episode").await
    }

    pub async fn count_media_files(&self) -> StoreResult<u64> {
        self.count_table("media_file").await
    }

    pub async fn count_subtitles(&self) -> StoreResult<u64> {
        self.count_table("subtitle_file").await
    }

    pub async fn count_indexers(&self) -> StoreResult<u64> {
        self.count_table("indexer").await
    }

    pub async fn count_profiles(&self, kind: Option<MediaKind>) -> StoreResult<u64> {
        match kind {
            Some(k) => {
                let mut response = self
                    .db
                    .query("SELECT count() AS total FROM profile WHERE kind = $kind GROUP ALL")
                    .bind(("kind", media_kind_to_str(k).to_owned()))
                    .await?
                    .check()?;
                let rows: Vec<CountRow> = response.take(0)?;
                Ok(rows
                    .first()
                    .and_then(|r| u64::try_from(r.total).ok())
                    .unwrap_or(0))
            }
            None => self.count_table("profile").await,
        }
    }

    pub async fn count_rule_packs(&self) -> StoreResult<u64> {
        self.count_table("rule_pack").await
    }

    pub async fn list_titles(&self) -> StoreResult<Vec<Title>> {
        let mut response = self
            .db
            .query("SELECT * FROM title ORDER BY sort_name ASC")
            .await?
            .check()?;
        let rows: Vec<TitleRow> = response.take(0)?;
        rows.into_iter().map(TitleRow::into_domain).collect()
    }

    pub async fn list_episodes_for_title(&self, title_id: &str) -> StoreResult<Vec<Episode>> {
        let mut response = self
            .db
            .query(
                "SELECT * FROM episode \
                 WHERE title_id = $title_id \
                 ORDER BY season_number ASC, episode_number ASC",
            )
            .bind(("title_id", title_id.to_owned()))
            .await?
            .check()?;
        let rows: Vec<EpisodeRow> = response.take(0)?;
        rows.into_iter().map(EpisodeRow::into_domain).collect()
    }

    pub async fn list_profiles(&self) -> StoreResult<Vec<ProfileRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM profile ORDER BY name ASC")
            .await?
            .check()?;
        let rows: Vec<ProfileRow> = response.take(0)?;
        rows.into_iter().map(ProfileRow::into_record).collect()
    }

    pub async fn list_rule_packs(&self) -> StoreResult<Vec<RulePackRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM rule_pack ORDER BY name ASC")
            .await?
            .check()?;
        let rows: Vec<RulePackRow> = response.take(0)?;
        Ok(rows.into_iter().map(RulePackRow::into_record).collect())
    }

    pub async fn list_indexers(&self) -> StoreResult<Vec<IndexerRecord>> {
        let mut response = self
            .db
            .query("SELECT * FROM indexer ORDER BY priority ASC, name ASC")
            .await?
            .check()?;
        let rows: Vec<IndexerRow> = response.take(0)?;
        rows.into_iter().map(IndexerRow::into_record).collect()
    }

    pub async fn record_shadow_run_atomic(
        &self,
        run: &ShadowRunRecord,
        divergences: &[ShadowDivergenceRecord],
    ) -> StoreResult<(ShadowRunRecord, Vec<ShadowDivergenceRecord>)> {
        #[derive(Debug, SurrealValue)]
        #[surreal(crate = "surrealdb::types")]
        struct DivergenceParam {
            id: String,
            run_id: String,
            app: String,
            target_kind: String,
            target_id: Option<String>,
            release_id: Option<String>,
            release_title: String,
            rustarrr_decision: String,
            legacy_action: String,
            divergence_kind: String,
            improvement_reason: Option<String>,
            score: i64,
            matched_rules: Vec<RuleScoreRow>,
            rejections: Vec<String>,
            recorded_at: Datetime,
            target_rec: Option<RecordId>,
            release_rec: Option<RecordId>,
        }

        let _guard = self.write_lock.lock().await;
        let candidates_evaluated = i64::try_from(run.candidates_evaluated).map_err(|_| {
            StoreError::InvalidInput(format!(
                "candidates_evaluated overflow: {}",
                run.candidates_evaluated
            ))
        })?;
        let matches = i64::try_from(run.matches)
            .map_err(|_| StoreError::InvalidInput(format!("matches overflow: {}", run.matches)))?;
        let div_count = i64::try_from(run.divergences).map_err(|_| {
            StoreError::InvalidInput(format!("divergences overflow: {}", run.divergences))
        })?;
        let feed_indexers_ok = i64::try_from(run.feed_indexers_ok).map_err(|_| {
            StoreError::InvalidInput(format!(
                "feed_indexers_ok overflow: {}",
                run.feed_indexers_ok
            ))
        })?;
        let feed_indexers_failed = i64::try_from(run.feed_indexers_failed).map_err(|_| {
            StoreError::InvalidInput(format!(
                "feed_indexers_failed overflow: {}",
                run.feed_indexers_failed
            ))
        })?;
        let feed_candidates_evaluated =
            i64::try_from(run.feed_candidates_evaluated).map_err(|_| {
                StoreError::InvalidInput(format!(
                    "feed_candidates_evaluated overflow: {}",
                    run.feed_candidates_evaluated
                ))
            })?;
        let history_replay_candidates_evaluated =
            i64::try_from(run.history_replay_candidates_evaluated).map_err(|_| {
                StoreError::InvalidInput(format!(
                    "history_replay_candidates_evaluated overflow: {}",
                    run.history_replay_candidates_evaluated
                ))
            })?;

        let div_params: Vec<DivergenceParam> = divergences
            .iter()
            .map(|d| {
                let target_rec = match (d.target_kind.as_str(), d.target_id.as_deref()) {
                    ("title", Some(id)) => Some(RecordId::new("title", id.to_owned())),
                    ("episode", Some(id)) => Some(RecordId::new("episode", id.to_owned())),
                    _ => None,
                };
                let release_rec = d
                    .release_id
                    .as_deref()
                    .map(|id| RecordId::new("release", id.to_owned()));
                DivergenceParam {
                    id: d.id.clone(),
                    run_id: d.run_id.clone(),
                    app: d.app.clone(),
                    target_kind: d.target_kind.clone(),
                    target_id: d.target_id.clone(),
                    release_id: d.release_id.clone(),
                    release_title: d.release_title.clone(),
                    rustarrr_decision: d.rustarrr_decision.clone(),
                    legacy_action: d.legacy_action.clone(),
                    divergence_kind: d.divergence_kind.clone(),
                    improvement_reason: d.improvement_reason.clone(),
                    score: i64::from(d.score),
                    matched_rules: d
                        .matched_rules
                        .iter()
                        .map(RuleScoreRow::from_domain)
                        .collect(),
                    rejections: d.rejections.clone(),
                    recorded_at: Datetime::from(d.recorded_at),
                    target_rec,
                    release_rec,
                }
            })
            .collect();

        let mut response = self
            .db
            .query(
                "BEGIN TRANSACTION; \
                 LET $run = type::record('shadow_run', $run_id); \
                 LET $old_divs = (SELECT VALUE id FROM shadow_divergence WHERE run_id = $run_id); \
                 DELETE shadow_has_divergence WHERE in = $run OR out IN $old_divs; \
                 DELETE shadow_targets WHERE in IN $old_divs; \
                 DELETE shadow_evaluated_release WHERE in IN $old_divs; \
                 DELETE shadow_divergence WHERE run_id = $run_id; \
                 LET $run_row = (UPSERT ONLY $run SET \
                    app = $app, \
                    started_at = $started_at, \
                    completed_at = $completed_at, \
                    candidates_evaluated = $candidates_evaluated, \
                    matches = $matches, \
                    divergences = $divergences_count, \
                    feed_indexers_ok = $feed_indexers_ok, \
                    feed_indexers_failed = $feed_indexers_failed, \
                    feed_errors = $feed_errors, \
                    feed_candidates_evaluated = $feed_candidates_evaluated, \
                    history_replay_candidates_evaluated = $history_replay_candidates_evaluated, \
                    summary = $summary \
                 RETURN AFTER); \
                 FOR $d IN $divs { \
                    LET $div_id = $d.id; \
                    IF string::len(string::trim($div_id)) = 0 OR $d.run_id != $run_id { \
                        THROW 'invalid shadow divergence in atomic transaction'; \
                    }; \
                    LET $div = type::record('shadow_divergence', $div_id); \
                    UPSERT ONLY $div SET \
                        run_id = $d.run_id, \
                        app = $d.app, \
                        target_kind = $d.target_kind, \
                        target_id = $d.target_id, \
                        release_id = $d.release_id, \
                        release_title = $d.release_title, \
                        rustarrr_decision = $d.rustarrr_decision, \
                        legacy_action = $d.legacy_action, \
                        divergence_kind = $d.divergence_kind, \
                        improvement_reason = $d.improvement_reason, \
                        score = $d.score, \
                        matched_rules = $d.matched_rules, \
                        rejections = $d.rejections, \
                        recorded_at = $d.recorded_at; \
                    IF array::len(SELECT VALUE id FROM shadow_has_divergence WHERE in = $run AND out = $div) = 0 { \
                        RELATE $run->shadow_has_divergence->$div; \
                    }; \
                    LET $t = $d.target_rec; \
                    IF $t IS NOT NONE AND (SELECT VALUE id FROM ONLY $t) != NONE { \
                        IF array::len(SELECT VALUE id FROM shadow_targets WHERE in = $div AND out = $t) = 0 { \
                            RELATE $div->shadow_targets->$t; \
                        }; \
                    }; \
                    LET $r = $d.release_rec; \
                    IF $r IS NOT NONE AND (SELECT VALUE id FROM ONLY $r) != NONE { \
                        IF array::len(SELECT VALUE id FROM shadow_evaluated_release WHERE in = $div AND out = $r) = 0 { \
                            RELATE $div->shadow_evaluated_release->$r; \
                        }; \
                    }; \
                 }; \
                 LET $div_rows = (SELECT * FROM shadow_divergence WHERE run_id = $run_id ORDER BY recorded_at DESC); \
                 RETURN { run: $run_row, divergences: $div_rows }; \
                 COMMIT TRANSACTION;",
            )
            .bind(("run_id", run.id.clone()))
            .bind(("app", run.app.clone()))
            .bind(("started_at", Datetime::from(run.started_at)))
            .bind(("completed_at", Datetime::from(run.completed_at)))
            .bind(("candidates_evaluated", candidates_evaluated))
            .bind(("matches", matches))
            .bind(("divergences_count", div_count))
            .bind(("feed_indexers_ok", feed_indexers_ok))
            .bind(("feed_indexers_failed", feed_indexers_failed))
            .bind(("feed_errors", run.feed_errors.clone()))
            .bind(("feed_candidates_evaluated", feed_candidates_evaluated))
            .bind((
                "history_replay_candidates_evaluated",
                history_replay_candidates_evaluated,
            ))
            .bind(("summary", run.summary.clone()))
            .bind(("divs", div_params))
            .await?
            .check()?;

        #[derive(Debug, SurrealValue)]
        #[surreal(crate = "surrealdb::types")]
        struct AtomicShadowRunResult {
            run: Option<ShadowRunRow>,
            divergences: Vec<ShadowDivergenceRow>,
        }

        let ret = txn_return_index(&response);
        let result: Option<AtomicShadowRunResult> = response.take(ret)?;
        let result = result.ok_or_else(|| StoreError::NotFound {
            table: "shadow_run",
            id: run.id.clone(),
        })?;
        let persisted_run = result
            .run
            .ok_or_else(|| StoreError::NotFound {
                table: "shadow_run",
                id: run.id.clone(),
            })?
            .into_record()?;
        let persisted_divs = result
            .divergences
            .into_iter()
            .map(ShadowDivergenceRow::into_record)
            .collect::<StoreResult<Vec<_>>>()?;
        Ok((persisted_run, persisted_divs))
    }

    pub async fn list_shadow_runs(
        &self,
        limit: Option<usize>,
    ) -> StoreResult<Vec<ShadowRunRecord>> {
        let mut response = match limit {
            Some(lim) => self
                .db
                .query("SELECT * FROM shadow_run ORDER BY started_at DESC LIMIT $limit")
                .bind(("limit", i64::try_from(lim).unwrap_or(i64::MAX)))
                .await?
                .check()?,
            None => self
                .db
                .query("SELECT * FROM shadow_run ORDER BY started_at DESC")
                .await?
                .check()?,
        };
        let rows: Vec<ShadowRunRow> = response.take(0)?;
        rows.into_iter().map(ShadowRunRow::into_record).collect()
    }

    pub async fn list_shadow_divergences(
        &self,
        run_id: Option<&str>,
        app: Option<&str>,
        limit: Option<usize>,
    ) -> StoreResult<Vec<ShadowDivergenceRecord>> {
        let mut conditions = Vec::new();
        if run_id.is_some() {
            conditions.push("run_id = $run_id");
        }
        if app.is_some() {
            conditions.push("app = $app");
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", conditions.join(" AND "))
        };
        let limit_clause = if limit.is_some() { " LIMIT $limit" } else { "" };
        let sql = format!(
            "SELECT * FROM shadow_divergence{where_clause} ORDER BY recorded_at DESC{limit_clause}"
        );
        let mut query = self.db.query(sql);
        if let Some(id) = run_id {
            query = query.bind(("run_id", id.to_owned()));
        }
        if let Some(a) = app {
            query = query.bind(("app", a.to_owned()));
        }
        if let Some(lim) = limit {
            query = query.bind(("limit", i64::try_from(lim).unwrap_or(i64::MAX)));
        }
        let mut response = query.await?.check()?;
        let rows: Vec<ShadowDivergenceRow> = response.take(0)?;
        rows.into_iter()
            .map(ShadowDivergenceRow::into_record)
            .collect()
    }

    pub async fn shadow_divergence_graph_links(
        &self,
        divergence_id: &str,
    ) -> StoreResult<ShadowDivergenceLinks> {
        #[derive(Debug, SurrealValue)]
        #[surreal(crate = "surrealdb::types")]
        struct LinksRow {
            run_ids: Vec<RecordId>,
            target_refs: Vec<RecordId>,
            release_ids: Vec<RecordId>,
        }

        let mut response = self
            .db
            .query(
                "SELECT \
                    <-shadow_has_divergence<-shadow_run.id AS run_ids, \
                    ->shadow_targets->(title, episode).id AS target_refs, \
                    ->shadow_evaluated_release->release.id AS release_ids \
                 FROM ONLY type::record('shadow_divergence', $id)",
            )
            .bind(("id", divergence_id.to_owned()))
            .await?
            .check()?;
        let row: Option<LinksRow> = response.take(0)?;
        let Some(row) = row else {
            return Err(StoreError::NotFound {
                table: "shadow_divergence",
                id: divergence_id.to_owned(),
            });
        };
        Ok(ShadowDivergenceLinks {
            run_ids: row.run_ids.iter().map(record_id_key_string).collect(),
            target_refs: row.target_refs.iter().map(record_ref).collect(),
            release_ids: row.release_ids.iter().map(record_id_key_string).collect(),
        })
    }

    pub async fn upsert_title_original_language(
        &self,
        title_id: &str,
        language: &str,
    ) -> StoreResult<()> {
        self.db
            .query(
                "UPSERT type::record('title_original_language', $title_id) SET \
                    title_id = $title_id, \
                    language = $language",
            )
            .bind(("title_id", title_id.to_owned()))
            .bind(("language", language.to_owned()))
            .await?
            .check()?;
        Ok(())
    }

    pub async fn get_title_original_language(&self, title_id: &str) -> StoreResult<Option<String>> {
        let mut response = self
            .db
            .query("SELECT VALUE language FROM ONLY type::record('title_original_language', $title_id)")
            .bind(("title_id", title_id.to_owned()))
            .await?
            .check()?;
        let lang: Option<String> = response.take(0)?;
        Ok(lang)
    }

    pub async fn list_title_original_languages(
        &self,
    ) -> StoreResult<std::collections::BTreeMap<String, String>> {
        #[derive(Debug, SurrealValue)]
        #[surreal(crate = "surrealdb::types")]
        struct LangRow {
            title_id: String,
            language: String,
        }

        let mut response = self
            .db
            .query("SELECT title_id, language FROM title_original_language")
            .await?
            .check()?;
        let rows: Vec<LangRow> = response.take(0)?;
        Ok(rows.into_iter().map(|r| (r.title_id, r.language)).collect())
    }

    pub async fn count_existing_ids(&self, table: &str, ids: &[String]) -> StoreResult<u64> {
        let allowed = match table {
            "title" | "season" | "episode" | "media_file" | "subtitle_file" | "indexer"
            | "profile" | "rule_pack" | "history_entry" | "blocklist_entry" => table,
            other => {
                return Err(StoreError::InvalidInput(format!(
                    "unsupported count_existing_ids table: {other}"
                )));
            }
        };
        if ids.is_empty() {
            return Ok(0);
        }
        let records: Vec<RecordId> = ids
            .iter()
            .map(|id| RecordId::new(allowed, id.clone()))
            .collect();
        let sql = format!("SELECT count() AS total FROM {allowed} WHERE id IN $records GROUP ALL");
        let mut response = self
            .db
            .query(sql)
            .bind(("records", records))
            .await?
            .check()?;
        let rows: Vec<CountRow> = response.take(0)?;
        Ok(rows
            .first()
            .and_then(|r| u64::try_from(r.total).ok())
            .unwrap_or(0))
    }

    pub async fn get_release(&self, id: &str) -> StoreResult<Option<IndexerRelease>> {
        let mut response = self
            .db
            .query("SELECT * FROM ONLY type::record('release', $id)")
            .bind(("id", id.to_owned()))
            .await?
            .check()?;
        let row: Option<ReleaseRow> = response.take(0)?;
        row.map(ReleaseRow::into_domain).transpose()
    }
}
