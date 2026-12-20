use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use reqwest::Client;
use rustarrr_domain::{
    CanonStatus, Episode, ExternalIds, MediaFile, MediaKind, MediaProbeSummary, Season,
    SubtitleFile, Title,
};
use rustarrr_meta::{SecretString, redact_secrets, redact_url};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, QualityProfile, QualityProfileItem,
    RegoModuleSource, RulePackSpec, ScoringEngine, compile_rule_pack,
};
use rustarrr_store::{
    BlocklistEntryRecord, HistoryEntryRecord, IndexerRecord, MediaTarget, ProfileRecord,
    RulePackRecord, Store, StoreError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use thiserror::Error;
use url::Url;

const DEFAULT_PAGE_SIZE: u32 = 250;
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MAX_PAGINATION_PAGES: u32 = 5_000;
const USER_AGENT: &str = "rustarrr-importer/0.1";

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("invalid endpoint URL for {app}: {message}")]
    InvalidEndpoint { app: &'static str, message: String },
    #[error("HTTP request to {app} ({url}) failed: {message}")]
    Http {
        app: &'static str,
        url: String,
        message: String,
    },
    #[error("HTTP {status} from {app} ({url}): {message}")]
    HttpStatus {
        app: &'static str,
        url: String,
        status: u16,
        message: String,
    },
    #[error("failed to decode {app} response from {url}: {message}")]
    Decode {
        app: &'static str,
        url: String,
        message: String,
    },
    #[error("{app} pagination at {url} exceeded ceiling of {max_pages} pages")]
    PaginationLimitExceeded {
        app: &'static str,
        url: String,
        max_pages: u32,
    },
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("policy compilation error for {app}: {message}")]
    PolicyCompile { app: &'static str, message: String },
}

#[derive(Clone)]
pub struct AppEndpointConfig {
    pub base_url: String,
    pub api_key: SecretString,
}

impl AppEndpointConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: SecretString::new(api_key),
        }
    }

    pub fn redacted_base_url(&self) -> String {
        redact_url(&self.base_url)
    }
}

impl fmt::Debug for AppEndpointConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppEndpointConfig")
            .field("base_url", &self.redacted_base_url())
            .field("api_key", &self.api_key)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ImportConfig {
    pub radarr: Option<AppEndpointConfig>,
    pub sonarr: Option<AppEndpointConfig>,
    pub prowlarr: Option<AppEndpointConfig>,
    pub bazarr: Option<AppEndpointConfig>,
    pub dry_run: bool,
    pub page_size: u32,
    pub timeout_secs: u64,
}

impl Default for ImportConfig {
    fn default() -> Self {
        Self {
            radarr: None,
            sonarr: None,
            prowlarr: None,
            bazarr: None,
            dry_run: true,
            page_size: DEFAULT_PAGE_SIZE,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryCount {
    pub source: u64,
    pub persisted: u64,
    pub matched: bool,
}

impl CategoryCount {
    fn new(source: u64, persisted: u64) -> Self {
        Self {
            source,
            persisted,
            matched: source == persisted,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledCustomFormatReport {
    pub app: String,
    pub pack_id: String,
    pub custom_format_count: u64,
    pub compiled_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub dry_run: bool,
    pub zero_loss: bool,
    pub movies: CategoryCount,
    pub series: CategoryCount,
    pub seasons: CategoryCount,
    pub episodes: CategoryCount,
    pub media_files: CategoryCount,
    pub subtitles: CategoryCount,
    pub indexers: CategoryCount,
    pub profiles: CategoryCount,
    pub custom_formats: CategoryCount,
    pub rule_packs: CategoryCount,
    pub history_entries: CategoryCount,
    pub blocklist_entries: CategoryCount,
    pub compiled_packs: Vec<CompiledCustomFormatReport>,
    pub discrepancies: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone)]
pub(crate) struct ReadOnlyApiClient {
    app: &'static str,
    base_url: Url,
    api_key: SecretString,
    http: Client,
}

impl fmt::Debug for ReadOnlyApiClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadOnlyApiClient")
            .field("app", &self.app)
            .field("base_url", &redact_url(self.base_url.as_str()))
            .field("api_key", &self.api_key)
            .finish()
    }
}

impl ReadOnlyApiClient {
    pub(crate) fn new(
        app: &'static str,
        endpoint: &AppEndpointConfig,
        timeout: Duration,
    ) -> Result<Self, ImportError> {
        let trimmed = endpoint.base_url.trim().trim_end_matches('/');
        let base_url = Url::parse(trimmed).map_err(|err| ImportError::InvalidEndpoint {
            app,
            message: redact_secrets(&err.to_string(), &[endpoint.api_key.expose()]),
        })?;
        let http = Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| ImportError::Http {
                app,
                url: redact_url(base_url.as_str()),
                message: redact_secrets(
                    &err.without_url().to_string(),
                    &[endpoint.api_key.expose()],
                ),
            })?;
        Ok(Self {
            app,
            base_url,
            api_key: endpoint.api_key.clone(),
            http,
        })
    }

    fn build_url(&self, path: &str, query: &[(&str, String)]) -> Result<Url, ImportError> {
        let joined = format!(
            "{}/{}",
            self.base_url.as_str().trim_end_matches('/'),
            path.trim_start_matches('/')
        );
        let mut url = Url::parse(&joined).map_err(|err| ImportError::InvalidEndpoint {
            app: self.app,
            message: self.sanitize(&err.to_string()),
        })?;
        if !query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in query {
                pairs.append_pair(k, v);
            }
        }
        Ok(url)
    }

    fn sanitize(&self, text: &str) -> String {
        let mut secrets: Vec<&str> = Vec::new();
        if !self.api_key.is_empty() {
            secrets.push(self.api_key.expose());
        }
        if let Some(pw) = self.base_url.password()
            && !pw.is_empty()
        {
            secrets.push(pw);
        }
        if !self.base_url.username().is_empty() {
            secrets.push(self.base_url.username());
        }
        if let Some(q) = self.base_url.query()
            && !q.is_empty()
        {
            secrets.push(q);
        }
        let redacted = redact_secrets(text, &secrets);
        redact_inline_urls(&redacted)
    }

    pub(crate) async fn get_json<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, ImportError> {
        let url = self.build_url(path, query)?;
        let safe_url = redact_url(url.as_str());
        let resp = self
            .http
            .get(url)
            .header("X-Api-Key", self.api_key.expose())
            .send()
            .await
            .map_err(|err| ImportError::Http {
                app: self.app,
                url: safe_url.clone(),
                message: self.sanitize(&err.without_url().to_string()),
            })?;

        let status = resp.status();
        let body = resp.text().await.map_err(|err| ImportError::Http {
            app: self.app,
            url: safe_url.clone(),
            message: self.sanitize(&err.without_url().to_string()),
        })?;

        if !status.is_success() {
            let snippet: String = body.chars().take(240).collect();
            return Err(ImportError::HttpStatus {
                app: self.app,
                url: safe_url,
                status: status.as_u16(),
                message: self.sanitize(&snippet),
            });
        }

        serde_json::from_str(&body).map_err(|err| ImportError::Decode {
            app: self.app,
            url: safe_url,
            message: self.sanitize(&err.to_string()),
        })
    }

    pub(crate) async fn get_paginated_v3<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        page_size: u32,
        extra_query: &[(&str, String)],
    ) -> Result<(u64, Vec<T>), ImportError> {
        self.get_paginated_v3_with_limit(path, page_size, extra_query, MAX_PAGINATION_PAGES)
            .await
    }

    async fn get_paginated_v3_with_limit<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        page_size: u32,
        extra_query: &[(&str, String)],
        max_pages: u32,
    ) -> Result<(u64, Vec<T>), ImportError> {
        let effective_page_size = page_size.max(1);
        let max_pages = max_pages.max(1);
        let mut all = Vec::new();
        let mut expected_total = 0u64;
        let mut finished = false;

        for page in 1..=max_pages {
            let mut query = vec![
                ("page", page.to_string()),
                ("pageSize", effective_page_size.to_string()),
            ];
            query.extend(extra_query.iter().cloned());

            let envelope: ServarrPage<T> = self.get_json(path, &query).await?;
            expected_total = envelope.total_records;
            if envelope.records.is_empty() {
                finished = true;
                break;
            }
            all.extend(envelope.records);
            if all.len() as u64 >= expected_total {
                finished = true;
                break;
            }
        }
        if !finished {
            let safe_url = redact_url(self.build_url(path, &[])?.as_str());
            return Err(ImportError::PaginationLimitExceeded {
                app: self.app,
                url: safe_url,
                max_pages,
            });
        }
        Ok((expected_total, all))
    }

    pub(crate) async fn get_paginated_bazarr<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        page_size: u32,
    ) -> Result<(u64, Vec<T>), ImportError> {
        self.get_paginated_bazarr_with_limit(path, page_size, MAX_PAGINATION_PAGES)
            .await
    }

    async fn get_paginated_bazarr_with_limit<T: for<'de> Deserialize<'de>>(
        &self,
        path: &str,
        page_size: u32,
        max_pages: u32,
    ) -> Result<(u64, Vec<T>), ImportError> {
        let effective_page_size = page_size.max(1);
        let max_pages = max_pages.max(1);
        let mut all = Vec::new();
        let mut expected_total: Option<u64> = None;
        let mut start = 0u64;
        let mut finished = false;

        for _ in 0..max_pages {
            let query = [
                ("start", start.to_string()),
                ("length", effective_page_size.to_string()),
            ];
            let envelope: BazarrDataPage<T> = self.get_json(path, &query).await?;
            if let Some(total) = envelope.total {
                expected_total = Some(total);
            }
            let fetched = envelope.data.len() as u64;
            if fetched == 0 {
                finished = true;
                break;
            }
            all.extend(envelope.data);
            start += fetched;
            match expected_total {
                Some(total) if all.len() as u64 >= total => {
                    finished = true;
                    break;
                }
                None if fetched < u64::from(effective_page_size) => {
                    finished = true;
                    break;
                }
                _ => {}
            }
        }
        if !finished {
            let safe_url = redact_url(self.build_url(path, &[])?.as_str());
            return Err(ImportError::PaginationLimitExceeded {
                app: self.app,
                url: safe_url,
                max_pages,
            });
        }
        Ok((expected_total.unwrap_or(all.len() as u64), all))
    }
}

pub(crate) fn same_origin(override_url: &str, trusted_url: &str) -> bool {
    let (Ok(over), Ok(trusted)) = (
        Url::parse(override_url.trim()),
        Url::parse(trusted_url.trim()),
    ) else {
        return false;
    };
    if over.host_str().is_none() || trusted.host_str().is_none() {
        return false;
    }
    if (!over.username().is_empty() && over.username() != trusted.username())
        || (over.password().is_some() && over.password() != trusted.password())
    {
        return false;
    }
    over.scheme() == trusted.scheme()
        && over.host_str() == trusted.host_str()
        && over.port_or_known_default() == trusted.port_or_known_default()
}

pub(crate) fn redact_inline_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("http://").or_else(|| rest.find("https://")) {
        out.push_str(&rest[..pos]);
        let candidate = &rest[pos..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>'))
            .unwrap_or(candidate.len());
        let raw_url = &candidate[..end];
        out.push_str(&redact_url(raw_url));
        rest = &candidate[end..];
    }
    out.push_str(rest);
    out
}

pub async fn run_dry_run_import(config: &ImportConfig) -> Result<ImportReport, ImportError> {
    let mut dry_config = config.clone();
    dry_config.dry_run = true;
    let store = Store::connect_memory().await?;
    let result = run_import_into_store(&store, &dry_config, true).await;
    let _ = store.shutdown().await;
    result
}

pub async fn run_import(store: &Store, config: &ImportConfig) -> Result<ImportReport, ImportError> {
    if config.dry_run {
        return run_dry_run_import(config).await;
    }
    run_import_into_store(store, config, false).await
}

#[derive(Default)]
struct ImportTracker {
    source_movies: u64,
    source_series: u64,
    source_seasons: u64,
    source_episodes: u64,
    source_media_files: u64,
    source_subtitles: u64,
    source_indexers: u64,
    source_profiles: u64,
    source_custom_formats: u64,
    compiled_custom_formats: u64,
    source_rule_packs: u64,
    source_history: u64,
    source_blocklist: u64,
    movie_ids: BTreeSet<String>,
    series_ids: BTreeSet<String>,
    season_ids: BTreeSet<String>,
    episode_ids: BTreeSet<String>,
    media_file_ids: BTreeSet<String>,
    subtitle_ids: BTreeSet<String>,
    indexer_ids: BTreeSet<String>,
    profile_ids: BTreeSet<String>,
    rule_pack_ids: BTreeSet<String>,
    history_ids: BTreeSet<String>,
    blocklist_ids: BTreeSet<String>,
    radarr_movie_files: HashMap<i64, String>,
    sonarr_episode_files: HashMap<i64, String>,
    path_to_media_file: HashMap<String, String>,
    compiled_packs: Vec<CompiledCustomFormatReport>,
    warnings: Vec<String>,
}

async fn run_import_into_store(
    store: &Store,
    config: &ImportConfig,
    dry_run: bool,
) -> Result<ImportReport, ImportError> {
    let timeout = Duration::from_secs(config.timeout_secs.max(1));
    let page_size = config.page_size.max(1);
    let mut tracker = ImportTracker::default();

    if let Some(radarr_cfg) = &config.radarr {
        let client = ReadOnlyApiClient::new("radarr", radarr_cfg, timeout)?;
        import_radarr(store, &client, page_size, &mut tracker).await?;
    }

    if let Some(sonarr_cfg) = &config.sonarr {
        let client = ReadOnlyApiClient::new("sonarr", sonarr_cfg, timeout)?;
        import_sonarr(store, &client, page_size, &mut tracker).await?;
    }

    if let Some(prowlarr_cfg) = &config.prowlarr {
        let client = ReadOnlyApiClient::new("prowlarr", prowlarr_cfg, timeout)?;
        import_prowlarr(store, &client, &mut tracker).await?;
    }

    if let Some(bazarr_cfg) = &config.bazarr {
        let client = ReadOnlyApiClient::new("bazarr", bazarr_cfg, timeout)?;
        import_bazarr(store, &client, page_size, &mut tracker).await?;
    }

    build_verified_report(store, dry_run, tracker).await
}

async fn import_radarr(
    store: &Store,
    client: &ReadOnlyApiClient,
    page_size: u32,
    tracker: &mut ImportTracker,
) -> Result<(), ImportError> {
    let profiles: Vec<ServarrQualityProfile> =
        client.get_json("/api/v3/qualityprofile", &[]).await?;
    tracker.source_profiles += profiles.len() as u64;
    for profile in &profiles {
        let record = convert_quality_profile("radarr", MediaKind::Movie, profile);
        store.upsert_profile(&record).await?;
        tracker.profile_ids.insert(record.id);
    }

    let cfs: Vec<ServarrCustomFormat> = client.get_json("/api/v3/customformat", &[]).await?;
    tracker.source_custom_formats += cfs.len() as u64;
    if !cfs.is_empty() {
        tracker.source_rule_packs += 1;
        compile_and_store_cfs(store, "radarr", AppDialect::Radarr, &cfs, tracker).await?;
    }

    let indexers: Vec<ServarrIndexer> = client.get_json("/api/v3/indexer", &[]).await?;
    tracker.source_indexers += indexers.len() as u64;
    for idx in &indexers {
        let record = convert_servarr_indexer("radarr", idx);
        store.upsert_indexer(&record).await?;
        tracker.indexer_ids.insert(record.id);
    }

    let movies: Vec<RadarrMovie> = client.get_json("/api/v3/movie", &[]).await?;
    tracker.source_movies += movies.len() as u64;
    for movie in &movies {
        let title_id = format!("radarr:movie:{}", movie.id);
        let title = Title {
            id: title_id.clone(),
            kind: MediaKind::Movie,
            name: movie.title.clone(),
            sort_name: movie
                .sort_title
                .clone()
                .unwrap_or_else(|| movie.title.to_lowercase()),
            year: movie.year.and_then(|y| u16::try_from(y).ok()),
            aliases: movie
                .alternate_titles
                .iter()
                .filter_map(|a| a.title.clone())
                .collect(),
            external_ids: ExternalIds {
                tmdb: movie.tmdb_id.and_then(|v| u64::try_from(v).ok()),
                imdb: movie.imdb_id.clone(),
                ..ExternalIds::default()
            },
            monitored: movie.monitored,
            profile_id: Some(format!("radarr:profile:{}", movie.quality_profile_id)),
            root_path: movie
                .root_folder_path
                .clone()
                .or_else(|| movie.path.clone()),
            aired_episode_count: None,
            added_at: movie.added.unwrap_or_else(Utc::now),
        };
        store.upsert_title(&title).await?;
        tracker.movie_ids.insert(title_id.clone());
        if let Some(lang) = movie
            .original_language
            .as_ref()
            .and_then(|l| l.name.as_deref())
            .filter(|l| !l.trim().is_empty())
        {
            store
                .upsert_title_original_language(&title_id, lang.trim())
                .await?;
        }

        if let Some(mf) = &movie.movie_file {
            tracker.source_media_files += 1;
            let media_file_id = format!("radarr:moviefile:{}", mf.id);
            let path = mf
                .path
                .clone()
                .or_else(|| {
                    movie
                        .path
                        .as_deref()
                        .zip(mf.relative_path.as_deref())
                        .map(|(root, rel)| format!("{}/{}", root.trim_end_matches('/'), rel))
                })
                .unwrap_or_else(|| format!("radarr://movie/{}/file/{}", movie.id, mf.id));
            let media_file = MediaFile {
                id: media_file_id.clone(),
                path: path.clone(),
                size_bytes: mf.size.max(0) as u64,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: mf.date_added.unwrap_or_else(Utc::now),
            };
            store
                .upsert_media_file(&MediaTarget::Title { id: title_id }, &media_file, &[], true)
                .await?;
            tracker.media_file_ids.insert(media_file_id.clone());
            tracker
                .radarr_movie_files
                .insert(movie.id, media_file_id.clone());
            tracker.path_to_media_file.insert(path, media_file_id);
        }
    }

    let (history_total, history_rows): (u64, Vec<ServarrHistoryItem>) = client
        .get_paginated_v3(
            "/api/v3/history",
            page_size,
            &[
                ("sortKey", "id".to_owned()),
                ("sortDirection", "ascending".to_owned()),
            ],
        )
        .await?;
    tracker.source_history += history_total;
    for row in &history_rows {
        let entry = convert_servarr_history("radarr", row);
        store.upsert_history_entry(&entry).await?;
        tracker.history_ids.insert(entry.id);
    }

    let (blocklist_total, blocklist_rows): (u64, Vec<ServarrBlocklistItem>) = client
        .get_paginated_v3("/api/v3/blocklist", page_size, &[])
        .await?;
    tracker.source_blocklist += blocklist_total;
    for row in &blocklist_rows {
        let entry = convert_servarr_blocklist("radarr", row);
        store.upsert_blocklist_entry(&entry).await?;
        tracker.blocklist_ids.insert(entry.id);
    }

    Ok(())
}

async fn import_sonarr(
    store: &Store,
    client: &ReadOnlyApiClient,
    page_size: u32,
    tracker: &mut ImportTracker,
) -> Result<(), ImportError> {
    let profiles: Vec<ServarrQualityProfile> =
        client.get_json("/api/v3/qualityprofile", &[]).await?;
    tracker.source_profiles += profiles.len() as u64;
    for profile in &profiles {
        let record = convert_quality_profile("sonarr", MediaKind::Series, profile);
        store.upsert_profile(&record).await?;
        tracker.profile_ids.insert(record.id);
    }

    let cfs: Vec<ServarrCustomFormat> = client.get_json("/api/v3/customformat", &[]).await?;
    tracker.source_custom_formats += cfs.len() as u64;
    if !cfs.is_empty() {
        tracker.source_rule_packs += 1;
        compile_and_store_cfs(store, "sonarr", AppDialect::Sonarr, &cfs, tracker).await?;
    }

    let indexers: Vec<ServarrIndexer> = client.get_json("/api/v3/indexer", &[]).await?;
    tracker.source_indexers += indexers.len() as u64;
    for idx in &indexers {
        let record = convert_servarr_indexer("sonarr", idx);
        store.upsert_indexer(&record).await?;
        tracker.indexer_ids.insert(record.id);
    }

    let series_list: Vec<SonarrSeries> = client.get_json("/api/v3/series", &[]).await?;
    tracker.source_series += series_list.len() as u64;
    let today = Utc::now().date_naive();

    for series in &series_list {
        let title_id = format!("sonarr:series:{}", series.id);
        let kind = if series
            .series_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("anime"))
        {
            MediaKind::Anime
        } else {
            MediaKind::Series
        };

        let mut title = Title {
            id: title_id.clone(),
            kind,
            name: series.title.clone(),
            sort_name: series
                .sort_title
                .clone()
                .unwrap_or_else(|| series.title.to_lowercase()),
            year: series.year.and_then(|y| u16::try_from(y).ok()),
            aliases: series
                .alternate_titles
                .iter()
                .filter_map(|a| a.title.clone())
                .collect(),
            external_ids: ExternalIds {
                tvdb: series.tvdb_id.and_then(|v| u64::try_from(v).ok()),
                tmdb: series.tmdb_id.and_then(|v| u64::try_from(v).ok()),
                imdb: series.imdb_id.clone(),
                ..ExternalIds::default()
            },
            monitored: series.monitored,
            profile_id: Some(format!("sonarr:profile:{}", series.quality_profile_id)),
            root_path: series
                .root_folder_path
                .clone()
                .or_else(|| series.path.clone()),
            aired_episode_count: None,
            added_at: series.added.unwrap_or_else(Utc::now),
        };
        store.upsert_title(&title).await?;
        tracker.series_ids.insert(title_id.clone());
        if let Some(lang) = series
            .original_language
            .as_ref()
            .and_then(|l| l.name.as_deref())
            .filter(|l| !l.trim().is_empty())
        {
            store
                .upsert_title_original_language(&title_id, lang.trim())
                .await?;
        }

        let mut persisted_seasons = BTreeSet::new();
        for s in &series.seasons {
            if let Ok(season_num) = u32::try_from(s.season_number) {
                let season = Season {
                    id: format!("sonarr:season:{}:{season_num}", series.id),
                    title_id: title_id.clone(),
                    season_number: season_num,
                    monitored: s.monitored,
                };
                store.upsert_season(&season).await?;
                tracker.season_ids.insert(season.id);
                if persisted_seasons.insert(season_num) {
                    tracker.source_seasons += 1;
                }
            }
        }

        let episodes: Vec<SonarrEpisode> = client
            .get_json("/api/v3/episode", &[("seriesId", series.id.to_string())])
            .await?;
        tracker.source_episodes += episodes.len() as u64;

        let mut file_to_episodes: HashMap<i64, Vec<String>> = HashMap::new();
        let mut aired_regular_count = 0u32;

        for ep in &episodes {
            let season_num = u32::try_from(ep.season_number).unwrap_or(0);
            let ep_num = u32::try_from(ep.episode_number).unwrap_or(0);
            let season_id = format!("sonarr:season:{}:{season_num}", series.id);
            if persisted_seasons.insert(season_num) {
                let season = Season {
                    id: season_id.clone(),
                    title_id: title_id.clone(),
                    season_number: season_num,
                    monitored: ep.monitored,
                };
                store.upsert_season(&season).await?;
                tracker.season_ids.insert(season_id.clone());
                tracker.source_seasons += 1;
            }

            let air_date = ep
                .air_date
                .as_deref()
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .or_else(|| ep.air_date_utc.map(|dt| dt.date_naive()));
            if season_num > 0 && air_date.is_some_and(|d| d <= today) {
                aired_regular_count += 1;
            }

            let ep_id = format!("sonarr:episode:{}", ep.id);
            let episode = Episode {
                id: ep_id.clone(),
                title_id: title_id.clone(),
                season_number: season_num,
                episode_number: ep_num,
                absolute_number: ep
                    .absolute_episode_number
                    .and_then(|n| u32::try_from(n).ok()),
                name: ep.title.clone(),
                air_date,
                monitored: ep.monitored,
                canon_status: CanonStatus::Unknown,
            };
            store.upsert_episode(&season_id, &episode).await?;
            tracker.episode_ids.insert(ep_id.clone());

            if let Some(file_id) = ep.episode_file_id
                && file_id > 0
            {
                file_to_episodes.entry(file_id).or_default().push(ep_id);
            }
        }

        if aired_regular_count > 0 {
            title.aired_episode_count = Some(aired_regular_count);
            store.upsert_title(&title).await?;
        }

        let episode_files: Vec<SonarrEpisodeFile> = client
            .get_json(
                "/api/v3/episodefile",
                &[("seriesId", series.id.to_string())],
            )
            .await?;
        tracker.source_media_files += episode_files.len() as u64;

        for ef in &episode_files {
            let media_file_id = format!("sonarr:episodefile:{}", ef.id);
            let path = ef
                .path
                .clone()
                .or_else(|| {
                    series
                        .path
                        .as_deref()
                        .zip(ef.relative_path.as_deref())
                        .map(|(root, rel)| format!("{}/{}", root.trim_end_matches('/'), rel))
                })
                .unwrap_or_else(|| format!("sonarr://series/{}/file/{}", series.id, ef.id));

            let media_file = MediaFile {
                id: media_file_id.clone(),
                path: path.clone(),
                size_bytes: ef.size.max(0) as u64,
                crc32: None,
                jellyfin_item_id: None,
                probe: MediaProbeSummary::default(),
                imported_at: ef.date_added.unwrap_or_else(Utc::now),
            };

            let linked_eps = file_to_episodes.get(&ef.id).cloned().unwrap_or_default();
            let primary_target = linked_eps
                .first()
                .map(|ep_id| MediaTarget::Episode { id: ep_id.clone() })
                .unwrap_or_else(|| MediaTarget::Title {
                    id: title_id.clone(),
                });

            store
                .upsert_media_file(&primary_target, &media_file, &[], true)
                .await?;
            tracker.media_file_ids.insert(media_file_id.clone());

            for extra_ep_id in linked_eps.iter().skip(1) {
                store
                    .link_media_file(
                        &MediaTarget::Episode {
                            id: extra_ep_id.clone(),
                        },
                        &media_file_id,
                    )
                    .await?;
            }

            for ep in &episodes {
                if ep.episode_file_id == Some(ef.id) {
                    tracker
                        .sonarr_episode_files
                        .insert(ep.id, media_file_id.clone());
                }
            }
            tracker.path_to_media_file.insert(path, media_file_id);
        }
    }

    let (history_total, history_rows): (u64, Vec<ServarrHistoryItem>) = client
        .get_paginated_v3(
            "/api/v3/history",
            page_size,
            &[
                ("sortKey", "id".to_owned()),
                ("sortDirection", "ascending".to_owned()),
            ],
        )
        .await?;
    tracker.source_history += history_total;
    for row in &history_rows {
        let entry = convert_servarr_history("sonarr", row);
        store.upsert_history_entry(&entry).await?;
        tracker.history_ids.insert(entry.id);
    }

    let (blocklist_total, blocklist_rows): (u64, Vec<ServarrBlocklistItem>) = client
        .get_paginated_v3("/api/v3/blocklist", page_size, &[])
        .await?;
    tracker.source_blocklist += blocklist_total;
    for row in &blocklist_rows {
        let entry = convert_servarr_blocklist("sonarr", row);
        store.upsert_blocklist_entry(&entry).await?;
        tracker.blocklist_ids.insert(entry.id);
    }

    Ok(())
}

async fn import_prowlarr(
    store: &Store,
    client: &ReadOnlyApiClient,
    tracker: &mut ImportTracker,
) -> Result<(), ImportError> {
    let indexers: Vec<ProwlarrIndexer> = client.get_json("/api/v1/indexer", &[]).await?;
    tracker.source_indexers += indexers.len() as u64;
    for idx in &indexers {
        let definition = idx
            .definition_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| idx.implementation.clone())
            .unwrap_or_else(|| "cardigann".to_owned());
        let sanitized_urls: Vec<String> = idx.indexer_urls.iter().map(|u| redact_url(u)).collect();
        let record = IndexerRecord {
            id: format!("prowlarr:indexer:{}", idx.id),
            name: idx.name.clone(),
            definition,
            enabled: idx.enable,
            priority: idx.priority,
            settings: json!({
                "source_app": "prowlarr",
                "source_id": idx.id,
                "protocol": idx.protocol,
                "implementation": idx.implementation,
                "indexer_urls": sanitized_urls,
                "supports_rss": idx.supports_rss,
                "supports_search": idx.supports_search,
                "fields": sanitize_servarr_fields(&idx.fields),
            }),
            backoff_until: None,
            last_error: None,
        };
        store.upsert_indexer(&record).await?;
        tracker.indexer_ids.insert(record.id);
    }
    Ok(())
}

async fn import_bazarr(
    store: &Store,
    client: &ReadOnlyApiClient,
    page_size: u32,
    tracker: &mut ImportTracker,
) -> Result<(), ImportError> {
    let _status: JsonValue = client.get_json("/api/system/status", &[]).await?;

    let movies_page: BazarrDataPage<BazarrMovie> = client.get_json("/api/movies", &[]).await?;
    for movie in &movies_page.data {
        let external_subs: Vec<&BazarrSubtitle> = movie
            .subtitles
            .iter()
            .filter(|s| s.path.as_deref().is_some_and(|p| !p.trim().is_empty()))
            .collect();
        if external_subs.is_empty() {
            continue;
        }
        tracker.source_subtitles += external_subs.len() as u64;

        let media_file_id = movie
            .radarr_id
            .and_then(|id| tracker.radarr_movie_files.get(&id).cloned())
            .or_else(|| {
                movie
                    .path
                    .as_deref()
                    .and_then(|p| tracker.path_to_media_file.get(p).cloned())
            });

        let Some(media_file_id) = media_file_id else {
            tracker.warnings.push(format!(
                "bazarr movie radarrId={:?} has {} external subtitle(s) with no imported media_file",
                movie.radarr_id,
                external_subs.len()
            ));
            continue;
        };

        let sub_ids = persist_bazarr_subtitles(store, &media_file_id, &external_subs).await?;
        tracker.subtitle_ids.extend(sub_ids);
    }

    let series_page: BazarrDataPage<BazarrSeries> = client.get_json("/api/series", &[]).await?;
    let series_ids: Vec<i64> = series_page
        .data
        .iter()
        .filter_map(|s| s.sonarr_series_id)
        .collect();

    if !series_ids.is_empty() {
        let query: Vec<(&str, String)> = series_ids
            .iter()
            .map(|id| ("seriesid[]", id.to_string()))
            .collect();
        let episodes_page: BazarrDataPage<BazarrEpisode> =
            client.get_json("/api/episodes", &query).await?;

        for ep in &episodes_page.data {
            let external_subs: Vec<&BazarrSubtitle> = ep
                .subtitles
                .iter()
                .filter(|s| s.path.as_deref().is_some_and(|p| !p.trim().is_empty()))
                .collect();
            if external_subs.is_empty() {
                continue;
            }
            tracker.source_subtitles += external_subs.len() as u64;

            let media_file_id = ep
                .sonarr_episode_id
                .and_then(|id| tracker.sonarr_episode_files.get(&id).cloned())
                .or_else(|| {
                    ep.path
                        .as_deref()
                        .and_then(|p| tracker.path_to_media_file.get(p).cloned())
                });

            let Some(media_file_id) = media_file_id else {
                tracker.warnings.push(format!(
                    "bazarr episode sonarrEpisodeId={:?} has {} external subtitle(s) with no imported media_file",
                    ep.sonarr_episode_id,
                    external_subs.len()
                ));
                continue;
            };

            let sub_ids = persist_bazarr_subtitles(store, &media_file_id, &external_subs).await?;
            tracker.subtitle_ids.extend(sub_ids);
        }
    }

    let (movie_hist_total, movie_hist_rows): (u64, Vec<BazarrHistoryItem>) = client
        .get_paginated_bazarr("/api/movies/history", page_size)
        .await?;
    tracker.source_history += movie_hist_total;
    for row in &movie_hist_rows {
        let entry = convert_bazarr_history("movie", row);
        store.upsert_history_entry(&entry).await?;
        tracker.history_ids.insert(entry.id);
    }

    let (ep_hist_total, ep_hist_rows): (u64, Vec<BazarrHistoryItem>) = client
        .get_paginated_bazarr("/api/episodes/history", page_size)
        .await?;
    tracker.source_history += ep_hist_total;
    for row in &ep_hist_rows {
        let entry = convert_bazarr_history("episode", row);
        store.upsert_history_entry(&entry).await?;
        tracker.history_ids.insert(entry.id);
    }

    Ok(())
}

async fn persist_bazarr_subtitles(
    store: &Store,
    media_file_id: &str,
    subtitles: &[&BazarrSubtitle],
) -> Result<Vec<String>, ImportError> {
    let mut used_langs = BTreeSet::new();
    let mut persisted_ids = Vec::with_capacity(subtitles.len());
    for (idx, sub) in subtitles.iter().enumerate() {
        let path = sub.path.clone().unwrap_or_default();
        let base_code = sub
            .code2
            .as_deref()
            .or(sub.code3.as_deref())
            .or(sub.name.as_deref())
            .unwrap_or("und")
            .trim()
            .to_ascii_lowercase();
        let mut lang_key = base_code.clone();
        if sub.hi.unwrap_or(false) {
            lang_key.push_str(":hi");
        }
        if sub.forced.unwrap_or(false) {
            lang_key.push_str(":forced");
        }
        if !used_langs.insert(lang_key.clone()) {
            let mut suffix = idx + 1;
            while !used_langs.insert(format!("{lang_key}:{suffix}")) {
                suffix += 1;
            }
            lang_key = format!("{lang_key}:{suffix}");
        }

        let sub_id = format!("bazarr:sub:{media_file_id}:{lang_key}");
        let record = SubtitleFile {
            id: sub_id.clone(),
            media_file_id: media_file_id.to_owned(),
            language: lang_key,
            path,
            source: "bazarr".to_owned(),
            verified: true,
            synced: false,
        };
        store.upsert_subtitle_file(&record).await?;
        persisted_ids.push(sub_id);
    }
    Ok(persisted_ids)
}

async fn compile_and_store_cfs(
    store: &Store,
    app: &'static str,
    dialect: AppDialect,
    raw_cfs: &[ServarrCustomFormat],
    tracker: &mut ImportTracker,
) -> Result<(), ImportError> {
    let pack_id = format!("imported_{app}_cfs");
    let custom_formats: Vec<CustomFormatSpec> = raw_cfs
        .iter()
        .map(|cf| CustomFormatSpec {
            app: dialect,
            name: cf.name.clone(),
            specifications: cf
                .specifications
                .iter()
                .map(|spec| CfSpecification {
                    name: spec.name.clone(),
                    implementation: spec.implementation.clone(),
                    negate: spec.negate,
                    required: spec.required,
                    fields: extract_cf_fields(&spec.fields),
                })
                .collect(),
        })
        .collect();

    let spec = RulePackSpec {
        id: pack_id.clone(),
        name: format!("Imported {app} Custom Formats"),
        version: format!("imported-{}", raw_cfs.len()),
        dialect,
        custom_formats,
        default_scores: BTreeMap::new(),
    };

    match compile_rule_pack(&spec).and_then(|compiled| {
        ScoringEngine::from_compiled_packs(std::slice::from_ref(&compiled))?;
        Ok(compiled)
    }) {
        Ok(compiled) => {
            let record = RulePackRecord {
                id: compiled.id.clone(),
                name: compiled.name.clone(),
                version: compiled.version.clone(),
                enabled: true,
                rego_source: compiled.rego_source.clone(),
                updated_at: Utc::now(),
            };
            store.upsert_rule_pack(&record).await?;
            tracker.rule_pack_ids.insert(pack_id.clone());
            tracker.compiled_custom_formats += raw_cfs.len() as u64;
            tracker.compiled_packs.push(CompiledCustomFormatReport {
                app: app.to_owned(),
                pack_id,
                custom_format_count: raw_cfs.len() as u64,
                compiled_ok: true,
                error: None,
            });
        }
        Err(err) => {
            tracker.compiled_packs.push(CompiledCustomFormatReport {
                app: app.to_owned(),
                pack_id,
                custom_format_count: raw_cfs.len() as u64,
                compiled_ok: false,
                error: Some(err.to_string()),
            });
            return Err(ImportError::PolicyCompile {
                app,
                message: err.to_string(),
            });
        }
    }
    Ok(())
}

async fn build_verified_report(
    store: &Store,
    dry_run: bool,
    tracker: ImportTracker,
) -> Result<ImportReport, ImportError> {
    let to_vec = |set: &BTreeSet<String>| set.iter().cloned().collect::<Vec<_>>();
    let persisted_movies = store
        .count_existing_ids("title", &to_vec(&tracker.movie_ids))
        .await?;
    let persisted_series = store
        .count_existing_ids("title", &to_vec(&tracker.series_ids))
        .await?;
    let persisted_seasons = store
        .count_existing_ids("season", &to_vec(&tracker.season_ids))
        .await?;
    let persisted_episodes = store
        .count_existing_ids("episode", &to_vec(&tracker.episode_ids))
        .await?;
    let persisted_media_files = store
        .count_existing_ids("media_file", &to_vec(&tracker.media_file_ids))
        .await?;
    let persisted_subtitles = store
        .count_existing_ids("subtitle_file", &to_vec(&tracker.subtitle_ids))
        .await?;
    let persisted_indexers = store
        .count_existing_ids("indexer", &to_vec(&tracker.indexer_ids))
        .await?;
    let persisted_profiles = store
        .count_existing_ids("profile", &to_vec(&tracker.profile_ids))
        .await?;
    let persisted_rule_packs = store
        .count_existing_ids("rule_pack", &to_vec(&tracker.rule_pack_ids))
        .await?;
    let persisted_history = store
        .count_existing_ids("history_entry", &to_vec(&tracker.history_ids))
        .await?;
    let persisted_blocklist = store
        .count_existing_ids("blocklist_entry", &to_vec(&tracker.blocklist_ids))
        .await?;

    let mut discrepancies = Vec::new();

    if !tracker.rule_pack_ids.is_empty() {
        let mut modules = Vec::new();
        for pack_id in &tracker.rule_pack_ids {
            if let Some(pack) = store.get_rule_pack(pack_id).await?
                && pack.enabled
            {
                modules.push(RegoModuleSource {
                    id: format!("pack_{}.rego", pack.id),
                    content: pack.rego_source,
                });
            }
        }
        if !modules.is_empty()
            && let Err(err) = ScoringEngine::from_rego_modules(modules)
        {
            discrepancies.push(format!(
                "persisted Rego rule packs failed ScoringEngine validation: {err}"
            ));
        }
    }

    let movies = CategoryCount::new(tracker.source_movies, persisted_movies);
    let series = CategoryCount::new(tracker.source_series, persisted_series);
    let seasons = CategoryCount::new(tracker.source_seasons, persisted_seasons);
    let episodes = CategoryCount::new(tracker.source_episodes, persisted_episodes);
    let media_files = CategoryCount::new(tracker.source_media_files, persisted_media_files);
    let subtitles = CategoryCount::new(tracker.source_subtitles, persisted_subtitles);
    let indexers = CategoryCount::new(tracker.source_indexers, persisted_indexers);
    let profiles = CategoryCount::new(tracker.source_profiles, persisted_profiles);
    let custom_formats = CategoryCount::new(
        tracker.source_custom_formats,
        tracker.compiled_custom_formats,
    );
    let rule_packs = CategoryCount::new(tracker.source_rule_packs, persisted_rule_packs);
    let history_entries = CategoryCount::new(tracker.source_history, persisted_history);
    let blocklist_entries = CategoryCount::new(tracker.source_blocklist, persisted_blocklist);

    for (label, count) in [
        ("movies", &movies),
        ("series", &series),
        ("seasons", &seasons),
        ("episodes", &episodes),
        ("media_files", &media_files),
        ("subtitles", &subtitles),
        ("indexers", &indexers),
        ("profiles", &profiles),
        ("custom_formats", &custom_formats),
        ("rule_packs", &rule_packs),
        ("history_entries", &history_entries),
        ("blocklist_entries", &blocklist_entries),
    ] {
        if !count.matched {
            discrepancies.push(format!(
                "{label} count mismatch: source={} persisted={}",
                count.source, count.persisted
            ));
        }
    }

    for pack in &tracker.compiled_packs {
        if !pack.compiled_ok {
            discrepancies.push(format!(
                "custom format pack {} ({}) failed to compile: {}",
                pack.pack_id,
                pack.app,
                pack.error.as_deref().unwrap_or("unknown error")
            ));
        }
    }

    let zero_loss = discrepancies.is_empty();
    Ok(ImportReport {
        dry_run,
        zero_loss,
        movies,
        series,
        seasons,
        episodes,
        media_files,
        subtitles,
        indexers,
        profiles,
        custom_formats,
        rule_packs,
        history_entries,
        blocklist_entries,
        compiled_packs: tracker.compiled_packs,
        discrepancies,
        warnings: tracker.warnings,
    })
}

fn convert_quality_profile(
    app: &str,
    kind: MediaKind,
    profile: &ServarrQualityProfile,
) -> ProfileRecord {
    let mut cutoff_name = None;
    let items: Vec<QualityProfileItem> = profile
        .items
        .iter()
        .filter_map(|item| convert_quality_profile_item(item, profile.cutoff, &mut cutoff_name))
        .collect();

    let mut format_scores = BTreeMap::new();
    for fi in &profile.format_items {
        format_scores.insert(fi.name.clone(), fi.score);
    }

    let policy_profile = QualityProfile {
        name: profile.name.clone(),
        upgrade_allowed: profile.upgrade_allowed,
        cutoff_name,
        min_format_score: profile.min_format_score,
        cutoff_format_score: profile.cutoff_format_score,
        min_upgrade_format_score: profile.min_upgrade_format_score.unwrap_or(1),
        items,
        format_scores,
    };

    ProfileRecord {
        id: format!("{app}:profile:{}", profile.id),
        name: profile.name.clone(),
        kind,
        cutoff_score: profile.cutoff_format_score,
        upgrade_allowed: profile.upgrade_allowed,
        required_subtitle_languages: Vec::new(),
        config: json!({
            "source_app": app,
            "source_id": profile.id,
            "cutoff_id": profile.cutoff,
            "policy_profile": policy_profile,
        }),
    }
}

fn convert_quality_profile_item(
    raw: &ServarrQualityProfileItem,
    cutoff_id: Option<i64>,
    cutoff_name: &mut Option<String>,
) -> Option<QualityProfileItem> {
    if let Some(quality) = &raw.quality {
        if cutoff_id == Some(quality.id) {
            *cutoff_name = Some(quality.name.clone());
        }
        return Some(QualityProfileItem::leaf(quality.name.clone(), raw.allowed));
    }

    let group_name = raw.name.clone()?;
    if cutoff_id == raw.id {
        *cutoff_name = Some(group_name.clone());
    }
    let members: Vec<QualityProfileItem> = raw
        .items
        .iter()
        .filter_map(|sub| {
            let q = sub.quality.as_ref()?;
            if cutoff_id == Some(q.id) {
                *cutoff_name = Some(q.name.clone());
            }
            Some(QualityProfileItem::leaf(q.name.clone(), raw.allowed))
        })
        .collect();

    Some(QualityProfileItem {
        name: group_name,
        allowed: raw.allowed,
        items: members,
    })
}

fn convert_servarr_indexer(app: &str, idx: &ServarrIndexer) -> IndexerRecord {
    let definition = idx
        .implementation
        .clone()
        .unwrap_or_else(|| "torznab".to_owned());
    let enabled = idx.enable_rss || idx.enable_automatic_search || idx.enable_interactive_search;
    IndexerRecord {
        id: format!("{app}:indexer:{}", idx.id),
        name: idx.name.clone(),
        definition,
        enabled,
        priority: idx.priority,
        settings: json!({
            "source_app": app,
            "source_id": idx.id,
            "protocol": idx.protocol,
            "implementation": idx.implementation,
            "enable_rss": idx.enable_rss,
            "enable_automatic_search": idx.enable_automatic_search,
            "enable_interactive_search": idx.enable_interactive_search,
            "supports_rss": idx.supports_rss,
            "supports_search": idx.supports_search,
            "fields": sanitize_servarr_fields(&idx.fields),
        }),
        backoff_until: None,
        last_error: None,
    }
}

fn is_secret_field(name: &str, privacy: Option<&str>) -> bool {
    if let Some(p) = privacy
        && matches!(
            p.to_ascii_lowercase().as_str(),
            "apikey" | "password" | "username" | "token"
        )
    {
        return true;
    }
    let lowered = name.to_ascii_lowercase();
    lowered.contains("apikey")
        || lowered.contains("api_key")
        || lowered.contains("password")
        || lowered.contains("passkey")
        || lowered.contains("cookie")
        || lowered.contains("secret")
        || lowered.contains("token")
}

fn sanitize_json_value(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::String(s) => {
            if s.starts_with("http://") || s.starts_with("https://") {
                JsonValue::String(redact_url(s))
            } else {
                JsonValue::String(redact_inline_urls(s))
            }
        }
        JsonValue::Array(items) => {
            JsonValue::Array(items.iter().map(sanitize_json_value).collect())
        }
        JsonValue::Object(map) => {
            let mut sanitized = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if is_secret_field(k, None) {
                    sanitized.insert(k.clone(), JsonValue::String("[REDACTED]".to_owned()));
                } else {
                    sanitized.insert(k.clone(), sanitize_json_value(v));
                }
            }
            JsonValue::Object(sanitized)
        }
        other => other.clone(),
    }
}

fn sanitize_servarr_fields(fields: &[ServarrField]) -> BTreeMap<String, JsonValue> {
    let mut out = BTreeMap::new();
    for field in fields {
        if is_secret_field(&field.name, field.privacy.as_deref()) {
            out.insert(
                field.name.clone(),
                JsonValue::String("[REDACTED]".to_owned()),
            );
        } else if let Some(value) = &field.value {
            out.insert(field.name.clone(), sanitize_json_value(value));
        }
    }
    out
}

fn extract_cf_fields(raw: &JsonValue) -> BTreeMap<String, JsonValue> {
    let mut map = BTreeMap::new();
    match raw {
        JsonValue::Array(items) => {
            for item in items {
                if let Some(name) = item.get("name").and_then(JsonValue::as_str)
                    && let Some(value) = item.get("value")
                {
                    map.insert(name.to_owned(), value.clone());
                }
            }
        }
        JsonValue::Object(obj) => {
            for (k, v) in obj {
                map.insert(k.clone(), v.clone());
            }
        }
        _ => {}
    }
    map
}

fn convert_servarr_history(app: &str, row: &ServarrHistoryItem) -> HistoryEntryRecord {
    let title_id = match app {
        "radarr" => row.movie_id.map(|id| format!("radarr:movie:{id}")),
        "sonarr" => row.series_id.map(|id| format!("sonarr:series:{id}")),
        _ => None,
    };
    let episode_id = row.episode_id.map(|id| format!("sonarr:episode:{id}"));
    let quality = row
        .quality
        .as_ref()
        .and_then(|q| q.quality.as_ref())
        .map(|q| q.name.clone());
    let languages: Vec<String> = row
        .languages
        .iter()
        .filter_map(|l| l.name.clone())
        .collect();
    let indexer = row
        .indexer
        .as_deref()
        .or_else(|| {
            row.data
                .as_ref()
                .and_then(|d| d.get("indexer"))
                .and_then(JsonValue::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let size_bytes = parse_optional_u64(row.size.as_ref()).or_else(|| {
        row.data
            .as_ref()
            .and_then(|d| d.get("size"))
            .and_then(|v| parse_optional_u64(Some(v)))
    });
    let source_id = row.id.to_string();
    HistoryEntryRecord {
        id: format!("{app}:history:{source_id}"),
        source_app: app.to_owned(),
        source_id,
        event_type: row.event_type.clone(),
        title_id,
        episode_id,
        source_title: row.source_title.clone(),
        quality,
        languages,
        custom_format_score: row.custom_format_score,
        download_id: row.download_id.clone(),
        occurred_at: row.date.unwrap_or_else(Utc::now),
        payload: json!({
            "movie_id": row.movie_id,
            "series_id": row.series_id,
            "episode_id": row.episode_id,
            "indexer": indexer,
            "size_bytes": size_bytes,
            "custom_formats": row.custom_formats.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            "quality_cutoff_not_met": row.quality_cutoff_not_met,
        }),
    }
}

fn parse_optional_u64(value: Option<&JsonValue>) -> Option<u64> {
    let value = value?;
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    if let Some(n) = value.as_i64() {
        return u64::try_from(n).ok();
    }
    value.as_str()?.trim().parse::<u64>().ok()
}

fn convert_servarr_blocklist(app: &str, row: &ServarrBlocklistItem) -> BlocklistEntryRecord {
    let title_id = match app {
        "radarr" => row.movie_id.map(|id| format!("radarr:movie:{id}")),
        "sonarr" => row.series_id.map(|id| format!("sonarr:series:{id}")),
        _ => None,
    };
    let episode_ids: Vec<String> = row
        .episode_ids
        .iter()
        .map(|id| format!("sonarr:episode:{id}"))
        .collect();
    let quality = row
        .quality
        .as_ref()
        .and_then(|q| q.quality.as_ref())
        .map(|q| q.name.clone());
    let source_id = row.id.to_string();
    BlocklistEntryRecord {
        id: format!("{app}:blocklist:{source_id}"),
        source_app: app.to_owned(),
        source_id,
        title_id,
        episode_ids,
        source_title: row.source_title.clone().unwrap_or_default(),
        indexer: row.indexer.clone(),
        protocol: row.protocol.clone(),
        quality,
        message: row.message.clone(),
        recorded_at: row.date.unwrap_or_else(Utc::now),
        payload: json!({
            "movie_id": row.movie_id,
            "series_id": row.series_id,
        }),
    }
}

fn convert_bazarr_history(scope: &str, row: &BazarrHistoryItem) -> HistoryEntryRecord {
    let lang_code = row
        .language
        .as_ref()
        .and_then(|l| l.code2.clone().or_else(|| l.code3.clone()))
        .unwrap_or_default();
    let hi = row.language.as_ref().and_then(|l| l.hi).unwrap_or(false);
    let forced = row
        .language
        .as_ref()
        .and_then(|l| l.forced)
        .unwrap_or(false);
    let parsed_ts = row
        .parsed_timestamp
        .as_deref()
        .or(row.timestamp.as_deref())
        .unwrap_or("");
    let composite = format!(
        "{scope}|{:?}|{:?}|{:?}|{}|{:?}|{:?}|{:?}|{}|{}|{}|{:?}",
        row.radarr_id,
        row.sonarr_series_id,
        row.sonarr_episode_id,
        parsed_ts,
        row.action,
        row.provider,
        row.subs_id,
        lang_code,
        hi,
        forced,
        row.description,
    );
    let hash = fnv1a_64_hex(&composite);
    let source_id = format!("{scope}:{hash}");

    let title_id = match scope {
        "movie" => row.radarr_id.map(|id| format!("radarr:movie:{id}")),
        "episode" => row.sonarr_series_id.map(|id| format!("sonarr:series:{id}")),
        _ => None,
    };
    let episode_id = row
        .sonarr_episode_id
        .map(|id| format!("sonarr:episode:{id}"));
    let languages = if lang_code.is_empty() {
        Vec::new()
    } else {
        vec![lang_code]
    };

    HistoryEntryRecord {
        id: format!("bazarr:history:{source_id}"),
        source_app: "bazarr".to_owned(),
        source_id,
        event_type: format!(
            "bazarr.{scope}.action_{}",
            row.action
                .map(|a| a.to_string())
                .unwrap_or_else(|| "unknown".to_owned())
        ),
        title_id,
        episode_id,
        source_title: row
            .description
            .clone()
            .or_else(|| row.subtitles_path.clone()),
        quality: None,
        languages,
        custom_format_score: None,
        download_id: row.subs_id.clone(),
        occurred_at: parse_bazarr_timestamp(row.parsed_timestamp.as_deref())
            .unwrap_or_else(Utc::now),
        payload: json!({
            "scope": scope,
            "action": row.action,
            "provider": row.provider,
            "score": row.score,
            "subs_id": row.subs_id,
        }),
    }
}

fn parse_bazarr_timestamp(raw: Option<&str>) -> Option<DateTime<Utc>> {
    let raw = raw?.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%m/%d/%y %H:%M:%S",
        "%d/%m/%y %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(Utc.from_utc_datetime(&naive));
        }
    }
    None
}

pub(crate) fn fnv1a_64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub(crate) async fn fetch_recent_servarr_history(
    app: &'static str,
    endpoint: &AppEndpointConfig,
    limit: u32,
    timeout: Duration,
) -> Result<Vec<HistoryEntryRecord>, ImportError> {
    let client = ReadOnlyApiClient::new(app, endpoint, timeout)?;
    let page_size = limit.clamp(1, 250);
    let page: ServarrPage<ServarrHistoryItem> = client
        .get_json(
            "/api/v3/history",
            &[
                ("page", "1".to_owned()),
                ("pageSize", page_size.to_string()),
                ("sortKey", "date".to_owned()),
                ("sortDirection", "descending".to_owned()),
            ],
        )
        .await?;
    Ok(page
        .records
        .iter()
        .map(|row| convert_servarr_history(app, row))
        .collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: Deserialize<'de>"))]
struct ServarrPage<T> {
    #[serde(default)]
    total_records: u64,
    #[serde(default = "Vec::new")]
    records: Vec<T>,
}

#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct BazarrDataPage<T> {
    #[serde(default = "Vec::new")]
    data: Vec<T>,
    #[serde(default)]
    total: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrAlternateTitle {
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrMovie {
    id: i64,
    title: String,
    sort_title: Option<String>,
    year: Option<i32>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    #[serde(default)]
    monitored: bool,
    #[serde(default)]
    quality_profile_id: i64,
    path: Option<String>,
    root_folder_path: Option<String>,
    added: Option<DateTime<Utc>>,
    #[serde(default)]
    alternate_titles: Vec<ServarrAlternateTitle>,
    original_language: Option<ServarrLanguage>,
    movie_file: Option<RadarrMovieFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarrMovieFile {
    id: i64,
    path: Option<String>,
    relative_path: Option<String>,
    #[serde(default)]
    size: i64,
    date_added: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SonarrSeries {
    id: i64,
    title: String,
    sort_title: Option<String>,
    year: Option<i32>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    series_type: Option<String>,
    #[serde(default)]
    monitored: bool,
    #[serde(default)]
    quality_profile_id: i64,
    path: Option<String>,
    root_folder_path: Option<String>,
    added: Option<DateTime<Utc>>,
    #[serde(default)]
    alternate_titles: Vec<ServarrAlternateTitle>,
    original_language: Option<ServarrLanguage>,
    #[serde(default)]
    seasons: Vec<SonarrSeason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SonarrSeason {
    season_number: i32,
    #[serde(default)]
    monitored: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SonarrEpisode {
    id: i64,
    season_number: i32,
    episode_number: i32,
    absolute_episode_number: Option<i32>,
    title: Option<String>,
    air_date: Option<String>,
    air_date_utc: Option<DateTime<Utc>>,
    #[serde(default)]
    monitored: bool,
    episode_file_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SonarrEpisodeFile {
    id: i64,
    path: Option<String>,
    relative_path: Option<String>,
    #[serde(default)]
    size: i64,
    date_added: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrQualityProfile {
    id: i64,
    name: String,
    #[serde(default)]
    upgrade_allowed: bool,
    cutoff: Option<i64>,
    #[serde(default)]
    min_format_score: i32,
    #[serde(default)]
    cutoff_format_score: i32,
    min_upgrade_format_score: Option<i32>,
    #[serde(default)]
    items: Vec<ServarrQualityProfileItem>,
    #[serde(default)]
    format_items: Vec<ServarrFormatItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrQualityProfileItem {
    id: Option<i64>,
    name: Option<String>,
    quality: Option<ServarrQuality>,
    #[serde(default)]
    items: Vec<ServarrQualityProfileItem>,
    #[serde(default)]
    allowed: bool,
}

#[derive(Deserialize)]
struct ServarrQuality {
    id: i64,
    name: String,
}

#[derive(Deserialize)]
struct ServarrFormatItem {
    name: String,
    #[serde(default)]
    score: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrCustomFormat {
    name: String,
    #[serde(default)]
    specifications: Vec<ServarrCfSpecification>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrCfSpecification {
    name: String,
    implementation: String,
    #[serde(default)]
    negate: bool,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    fields: JsonValue,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrField {
    name: String,
    value: Option<JsonValue>,
    privacy: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrIndexer {
    id: i64,
    name: String,
    implementation: Option<String>,
    protocol: Option<String>,
    #[serde(default = "default_priority")]
    priority: i32,
    #[serde(default)]
    enable_rss: bool,
    #[serde(default)]
    enable_automatic_search: bool,
    #[serde(default)]
    enable_interactive_search: bool,
    #[serde(default)]
    supports_rss: bool,
    #[serde(default)]
    supports_search: bool,
    #[serde(default)]
    fields: Vec<ServarrField>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProwlarrIndexer {
    id: i64,
    name: String,
    definition_name: Option<String>,
    implementation: Option<String>,
    protocol: Option<String>,
    #[serde(default = "default_priority")]
    priority: i32,
    #[serde(default)]
    enable: bool,
    #[serde(default)]
    indexer_urls: Vec<String>,
    #[serde(default)]
    supports_rss: bool,
    #[serde(default)]
    supports_search: bool,
    #[serde(default)]
    fields: Vec<ServarrField>,
}

fn default_priority() -> i32 {
    25
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrHistoryItem {
    id: i64,
    movie_id: Option<i64>,
    series_id: Option<i64>,
    episode_id: Option<i64>,
    source_title: Option<String>,
    #[serde(default)]
    event_type: String,
    date: Option<DateTime<Utc>>,
    download_id: Option<String>,
    quality: Option<ServarrQualityModel>,
    #[serde(default)]
    languages: Vec<ServarrLanguage>,
    custom_format_score: Option<i32>,
    #[serde(default)]
    custom_formats: Vec<ServarrNamedRef>,
    #[serde(default)]
    quality_cutoff_not_met: bool,
    indexer: Option<String>,
    size: Option<JsonValue>,
    data: Option<JsonValue>,
}

#[derive(Deserialize)]
struct ServarrQualityModel {
    quality: Option<ServarrQuality>,
}

#[derive(Deserialize)]
struct ServarrLanguage {
    name: Option<String>,
}

#[derive(Deserialize)]
struct ServarrNamedRef {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServarrBlocklistItem {
    id: i64,
    movie_id: Option<i64>,
    series_id: Option<i64>,
    #[serde(default)]
    episode_ids: Vec<i64>,
    source_title: Option<String>,
    indexer: Option<String>,
    protocol: Option<String>,
    quality: Option<ServarrQualityModel>,
    message: Option<String>,
    date: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BazarrMovie {
    radarr_id: Option<i64>,
    path: Option<String>,
    #[serde(default)]
    subtitles: Vec<BazarrSubtitle>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BazarrSeries {
    sonarr_series_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BazarrEpisode {
    sonarr_episode_id: Option<i64>,
    path: Option<String>,
    #[serde(default)]
    subtitles: Vec<BazarrSubtitle>,
}

#[derive(Deserialize)]
struct BazarrSubtitle {
    code2: Option<String>,
    code3: Option<String>,
    name: Option<String>,
    path: Option<String>,
    forced: Option<bool>,
    hi: Option<bool>,
}

#[derive(Deserialize)]
struct BazarrHistoryItem {
    #[serde(rename = "radarrId")]
    radarr_id: Option<i64>,
    #[serde(rename = "sonarrSeriesId")]
    sonarr_series_id: Option<i64>,
    #[serde(rename = "sonarrEpisodeId")]
    sonarr_episode_id: Option<i64>,
    action: Option<i64>,
    provider: Option<String>,
    score: Option<String>,
    subs_id: Option<String>,
    subtitles_path: Option<String>,
    description: Option<String>,
    timestamp: Option<String>,
    parsed_timestamp: Option<String>,
    language: Option<BazarrHistoryLanguage>,
}

#[derive(Deserialize)]
struct BazarrHistoryLanguage {
    code2: Option<String>,
    code3: Option<String>,
    forced: Option<bool>,
    hi: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn bazarr_pagination_ceiling_returns_error_instead_of_truncating() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let router = Router::new().route(
            "/api/episodes/history",
            get(|| async {
                Json(json!({
                    "data": [
                        { "action": 1, "subs_id": "s1" },
                        { "action": 1, "subs_id": "s2" }
                    ]
                }))
            }),
        );
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let client = ReadOnlyApiClient::new(
            "bazarr",
            &AppEndpointConfig::new(format!("http://{addr}"), "test-key"),
            Duration::from_secs(5),
        )
        .expect("client");

        let err = match client
            .get_paginated_bazarr_with_limit::<BazarrHistoryItem>("/api/episodes/history", 2, 2)
            .await
        {
            Err(err) => err,
            Ok((total, items)) => {
                panic!(
                    "expected PaginationLimitExceeded, got Ok(total={total}, len={})",
                    items.len()
                )
            }
        };
        assert!(
            matches!(
                err,
                ImportError::PaginationLimitExceeded {
                    app: "bazarr",
                    max_pages: 2,
                    ..
                }
            ),
            "unexpected error: {err:?}"
        );

        handle.abort();
    }
}
