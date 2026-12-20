use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use acid_cat_core::{CallFailure, Kind, RunResult, fail};
use chrono::{SecondsFormat, Utc};
use rustarrr_store::{Store, StoreConfig, StoreCredentials, StoreError};

use tokio::sync::watch;

use crate::bus::{DomainEvent, EventBus, InMemoryEventBus};
use crate::download_machine::{DownloadEvent, DownloadTransitionError, transition_download};
use crate::importer::{
    AppEndpointConfig, CategoryCount, ImportConfig, ImportError, ImportReport, run_dry_run_import,
    run_import, same_origin,
};
use crate::schema::{
    CachedStream, CanonStatus, DownloadCancelFailure, DownloadCancelInput, DownloadCancelOutput,
    DownloadCompletedPayload, DownloadFailedPayload, DownloadGrabFailure, DownloadGrabInput,
    DownloadGrabOutput, DownloadItemSummary, DownloadListInput, DownloadListOutput,
    DownloadMagnetFailure, DownloadMagnetInput, DownloadMagnetOutput, DownloadProgressedPayload,
    DownloadProtocol, DownloadReleasesFailure, DownloadReleasesInput, DownloadReleasesOutput,
    DownloadState, EpisodeSummary, EvaluatedRelease, ExternalIds, FileReadinessStatus,
    HealthGetOutput, HealthIssue, HealthSeverity, HistoryEntry, ImportCategoryCount,
    ImportCompiledPackSummary, IndexerAddFailure, IndexerAddInput, IndexerAddOutput,
    IndexerListInput, IndexerListOutput, IndexerSearchFailure, IndexerSearchInput,
    IndexerSearchOutput, IndexerSummary, IndexerTestFailure, IndexerTestInput, IndexerTestOutput,
    LibraryAddFailure, LibraryAddInput, LibraryAddOutput, LibraryImportFailure, LibraryImportInput,
    LibraryImportOutput, LibraryImportedPayload, LibraryItemSummary, LibraryListInput,
    LibraryListOutput, LibraryReadyPayload, LibraryRemoveFailure, LibraryRemoveInput,
    LibraryRemoveOutput, LibraryStatusFailure, LibraryStatusInput, LibraryStatusOutput,
    MediaFileSummary, MediaKind, MigrateImportFailure, MigrateImportInput, MigrateImportOutput,
    PolicyDecisionSummary, PolicyKind, PolicyListOutput, PolicyPack, PolicySetFailure,
    PolicySetInput, PolicySetOutput, ProfileListOutput, ProfileSetFailure, ProfileSetInput,
    ProfileSetOutput, QualityProfile, RawIndexerResult, ReleaseGrabbedPayload, RuleScore,
    SeasonSummary, ShadowDiffFailure, ShadowDiffInput, ShadowDiffOutput, ShadowDivergenceSummary,
    ShadowRunSummary, StreamFindFailure, StreamFindInput, StreamFindOutput,
    SubtitleCandidateSummary, SubtitleCheckFailure, SubtitleCheckInput, SubtitleCheckOutput,
    SubtitleFindFailure, SubtitleFindInput, SubtitleFindOutput, SubtitleGetFailure,
    SubtitleGetInput, SubtitleGetOutput, SubtitleSummary, SubtitleSyncFailure, SubtitleSyncInput,
    SubtitleSyncMode, SubtitleSyncOutput, TitleFindInput, TitleFindOutput, TitleGetFailure,
    TitleGetInput, TitleGetOutput, TitleMatch,
};
use crate::shadow::build_shadow_diff_report;

pub const SCOPE_MEDIA_READ: &str = "media.read";
pub const SCOPE_MEDIA_WRITE: &str = "media.write";
pub const SCOPE_ADMIN: &str = "admin";

#[derive(Clone, Debug)]
pub struct AuthContext {
    pub principal: Option<String>,
    pub scopes: BTreeSet<String>,
}

impl AuthContext {
    pub fn anonymous() -> Self {
        Self {
            principal: None,
            scopes: BTreeSet::new(),
        }
    }

    pub fn local_operator() -> Self {
        Self {
            principal: Some("local-operator".to_owned()),
            scopes: [SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        }
    }

    pub fn with_scopes(
        principal: Option<String>,
        scopes: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            principal,
            scopes: scopes.into_iter().map(Into::into).collect(),
        }
    }

    pub fn require_scope(&self, scope: &str) -> Result<(), CallFailure> {
        if self.scopes.contains(scope) {
            return Ok(());
        }
        if self.principal.is_none() {
            return Err(CallFailure::new(
                Kind::Unauthenticated,
                format!("Authentication required for scope '{scope}'."),
            ));
        }
        Err(CallFailure::new(
            Kind::Forbidden,
            format!("Caller lacks required scope '{scope}'."),
        ))
    }
}

#[derive(Clone, Debug, Default)]
pub struct TokenRegistry {
    tokens: BTreeMap<String, AuthContext>,
}

impl TokenRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, token: impl Into<String>, auth: AuthContext) {
        self.tokens.insert(token.into(), auth);
    }

    pub fn resolve(&self, token: Option<&str>) -> Option<AuthContext> {
        let token = token.map(str::trim).filter(|value| !value.is_empty())?;
        self.tokens.get(token).cloned()
    }
}

#[derive(Clone, Debug)]
struct StoredTitle {
    title_id: String,
    kind: MediaKind,
    name: String,
    year: Option<u16>,
    external_ids: ExternalIds,
    monitored: bool,
    profile_id: String,
    aired_episode_count: Option<u32>,
    seasons: Vec<SeasonSummary>,
    episodes: Vec<EpisodeSummary>,
    history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug)]
struct StoredState {
    next_id: u64,
    titles: BTreeMap<String, StoredTitle>,
    files: BTreeMap<String, MediaFileSummary>,
    subtitles: BTreeMap<String, SubtitleSummary>,
    downloads: BTreeMap<String, DownloadItemSummary>,
    releases: BTreeMap<String, Vec<EvaluatedRelease>>,
    streams: BTreeMap<String, Vec<CachedStream>>,
    indexers: BTreeMap<String, IndexerSummary>,
    profiles: BTreeMap<String, QualityProfile>,
    policies: BTreeMap<String, PolicyPack>,
    health_issues: Vec<HealthIssue>,
}

impl StoredState {
    fn seeded() -> Self {
        let mut profiles = BTreeMap::new();
        profiles.insert(
            "default-1080p".to_owned(),
            QualityProfile {
                profile_id: "default-1080p".to_owned(),
                name: "HD-1080p".to_owned(),
                cutoff: "web_dl_1080p".to_owned(),
                upgrade_allowed: true,
                min_custom_format_score: 0,
                wanted_subtitle_languages: vec!["en".to_owned()],
            },
        );

        let mut policies = BTreeMap::new();
        policies.insert(
            "default-scoring".to_owned(),
            PolicyPack {
                policy_id: "default-scoring".to_owned(),
                name: "Default Scoring".to_owned(),
                kind: PolicyKind::Scoring,
                rego_source: "package rustarrr.scoring\ndefault score = 0".to_owned(),
                enabled: true,
            },
        );

        let mut indexers = BTreeMap::new();
        indexers.insert(
            "idx-nyaa".to_owned(),
            IndexerSummary {
                indexer_id: "idx-nyaa".to_owned(),
                name: "Nyaa".to_owned(),
                definition: "nyaasi".to_owned(),
                base_url: Some("https://nyaa.si".to_owned()),
                priority: 25,
                enabled: true,
                solver_url: None,
            },
        );

        let mut titles = BTreeMap::new();
        titles.insert(
            "title-1".to_owned(),
            StoredTitle {
                title_id: "title-1".to_owned(),
                kind: MediaKind::Movie,
                name: "Example Film".to_owned(),
                year: Some(2024),
                external_ids: ExternalIds {
                    tmdb: Some(1001),
                    imdb: Some("tt0001001".to_owned()),
                    ..ExternalIds::default()
                },
                monitored: true,
                profile_id: "default-1080p".to_owned(),
                aired_episode_count: None,
                seasons: Vec::new(),
                episodes: Vec::new(),
                history: vec![HistoryEntry {
                    event: "library.added".to_owned(),
                    timestamp: now_rfc3339(),
                    summary: "Added Example Film (2024)".to_owned(),
                }],
            },
        );

        let mut files = BTreeMap::new();
        files.insert(
            "file-1".to_owned(),
            MediaFileSummary {
                media_file_id: "file-1".to_owned(),
                title_id: "title-1".to_owned(),
                path: "/media/movies/Example Film (2024)/Example Film (2024).mkv".to_owned(),
                size_bytes: 4_200_000_000,
                crc32: Some(0x1a2b_3c4d),
                jellyfin_item_id: Some("jf-1".to_owned()),
                audio_languages: vec!["en".to_owned()],
            },
        );

        let mut subtitles = BTreeMap::new();
        subtitles.insert(
            "sub-1".to_owned(),
            SubtitleSummary {
                subtitle_id: "sub-1".to_owned(),
                media_file_id: "file-1".to_owned(),
                language: "en".to_owned(),
                path: "/media/movies/Example Film (2024)/Example Film (2024).en.srt".to_owned(),
                source: "embedded".to_owned(),
                verified: true,
                synced: true,
            },
        );

        let mut releases = BTreeMap::new();
        releases.insert(
            "title-1".to_owned(),
            vec![EvaluatedRelease {
                release_guid: "rel-1".to_owned(),
                indexer_id: "idx-nyaa".to_owned(),
                title: "Example.Film.2024.1080p.WEB-DL.H265-GRP".to_owned(),
                size_bytes: Some(4_200_000_000),
                seeders: Some(42),
                decision: PolicyDecisionSummary {
                    accepted: true,
                    total_score: 120,
                    matched_rules: vec![RuleScore {
                        rule_name: "web_dl_1080p".to_owned(),
                        score: 120,
                    }],
                    rejections: Vec::new(),
                },
            }],
        );

        let mut streams = BTreeMap::new();
        streams.insert(
            "title-1".to_owned(),
            vec![CachedStream {
                stream_id: "stream-1".to_owned(),
                url: "https://debrid.invalid/streams/stream-1".to_owned(),
                quality: "1080p WEB-DL".to_owned(),
                audio: "EAC3 5.1".to_owned(),
                size_bytes: 4_200_000_000,
                cached: true,
                provider: "real_debrid".to_owned(),
            }],
        );

        let mut downloads = BTreeMap::new();
        downloads.insert(
            "dl-1".to_owned(),
            DownloadItemSummary {
                download_id: "dl-1".to_owned(),
                title_id: Some("title-1".to_owned()),
                protocol: DownloadProtocol::RealDebrid,
                name: "Example.Film.2024.1080p.WEB-DL.H265-GRP".to_owned(),
                state: DownloadState::Downloading,
                progress_bps: 5000,
                total_bytes: 4_200_000_000,
                downloaded_bytes: 2_100_000_000,
                output_path: None,
                error: None,
            },
        );

        Self {
            next_id: 100,
            titles,
            files,
            subtitles,
            downloads,
            releases,
            streams,
            indexers,
            profiles,
            policies,
            health_issues: Vec::new(),
        }
    }

    fn alloc_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("{prefix}-{}", self.next_id)
    }
}

#[derive(Clone)]
pub struct AppContext {
    bus: Arc<dyn EventBus>,
    state: Arc<RwLock<StoredState>>,
    auth: AuthContext,
    tokens: Arc<RwLock<TokenRegistry>>,
    serving_url: Arc<watch::Sender<Option<String>>>,
    store: Option<Arc<Store>>,
    store_is_durable: bool,
    shadow_mode: bool,
    import_sources: Option<Arc<ImportConfig>>,
}

impl Default for AppContext {
    fn default() -> Self {
        Self::new()
    }
}

impl AppContext {
    pub fn new() -> Self {
        Self::with_bus(Arc::new(InMemoryEventBus::default()))
    }

    pub fn from_env() -> Self {
        let mut ctx = Self::new();
        if let Ok(token) = std::env::var("RUSTARRR_API_TOKEN")
            && !token.trim().is_empty()
        {
            ctx.register_token(token, AuthContext::local_operator());
        }
        if let Some(import_cfg) = load_import_sources_from_env() {
            ctx = ctx.with_import_sources(import_cfg);
        }
        if matches!(shadow_mode_from_env(), Ok(true)) {
            ctx = ctx.with_shadow_mode(true);
        }
        ctx
    }

    pub async fn from_env_async() -> Result<Self, StoreError> {
        let shadow_mode = shadow_mode_from_env()?;
        let ctx = Self::from_env().with_shadow_mode(shadow_mode);
        let (store, is_durable) = open_store_from_env().await?;
        if is_durable {
            Ok(ctx.with_store(Arc::new(store)))
        } else {
            Ok(ctx.with_ephemeral_store(Arc::new(store)))
        }
    }

    pub fn with_bus(bus: Arc<dyn EventBus>) -> Self {
        let (serving_url, _) = watch::channel(None);
        Self {
            bus,
            state: Arc::new(RwLock::new(StoredState::seeded())),
            auth: AuthContext::local_operator(),
            tokens: Arc::new(RwLock::new(TokenRegistry::new())),
            serving_url: Arc::new(serving_url),
            store: None,
            store_is_durable: false,
            shadow_mode: false,
            import_sources: None,
        }
    }

    pub fn with_store(&self, store: Arc<Store>) -> Self {
        Self {
            bus: self.bus.clone(),
            state: self.state.clone(),
            auth: self.auth.clone(),
            tokens: self.tokens.clone(),
            serving_url: self.serving_url.clone(),
            store: Some(store),
            store_is_durable: true,
            shadow_mode: self.shadow_mode,
            import_sources: self.import_sources.clone(),
        }
    }

    pub fn with_ephemeral_store(&self, store: Arc<Store>) -> Self {
        Self {
            bus: self.bus.clone(),
            state: self.state.clone(),
            auth: self.auth.clone(),
            tokens: self.tokens.clone(),
            serving_url: self.serving_url.clone(),
            store: Some(store),
            store_is_durable: false,
            shadow_mode: self.shadow_mode,
            import_sources: self.import_sources.clone(),
        }
    }

    pub fn with_shadow_mode(&self, enabled: bool) -> Self {
        Self {
            bus: self.bus.clone(),
            state: self.state.clone(),
            auth: self.auth.clone(),
            tokens: self.tokens.clone(),
            serving_url: self.serving_url.clone(),
            store: self.store.clone(),
            store_is_durable: self.store_is_durable,
            shadow_mode: enabled,
            import_sources: self.import_sources.clone(),
        }
    }

    pub fn guard_shadow_mode(&self, capability: &str) -> Result<(), CallFailure> {
        if self.shadow_mode {
            return Err(CallFailure::new(
                Kind::Forbidden,
                format!("Capability '{capability}' is disabled while RUSTARRR_SHADOW_MODE=true."),
            ));
        }
        Ok(())
    }

    pub fn with_import_sources(&self, config: ImportConfig) -> Self {
        Self {
            bus: self.bus.clone(),
            state: self.state.clone(),
            auth: self.auth.clone(),
            tokens: self.tokens.clone(),
            serving_url: self.serving_url.clone(),
            store: self.store.clone(),
            store_is_durable: self.store_is_durable,
            shadow_mode: self.shadow_mode,
            import_sources: Some(Arc::new(config)),
        }
    }

    pub fn with_auth(&self, auth: AuthContext) -> Self {
        Self {
            bus: self.bus.clone(),
            state: self.state.clone(),
            auth,
            tokens: self.tokens.clone(),
            serving_url: self.serving_url.clone(),
            store: self.store.clone(),
            store_is_durable: self.store_is_durable,
            shadow_mode: self.shadow_mode,
            import_sources: self.import_sources.clone(),
        }
    }

    pub fn register_token(&self, token: impl Into<String>, auth: AuthContext) {
        self.tokens
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(token, auth);
    }

    pub fn authenticate_bearer(&self, bearer: Option<&str>) -> AuthContext {
        self.tokens
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .resolve(bearer)
            .unwrap_or_else(AuthContext::anonymous)
    }

    pub fn notify_serving(&self, base_url: String) {
        self.serving_url.send_replace(Some(base_url));
    }

    pub fn clear_serving(&self) {
        self.serving_url.send_replace(None);
    }

    pub fn current_serving_url(&self) -> Option<String> {
        self.serving_url.borrow().clone()
    }

    pub async fn wait_serving_url(&self) -> String {
        let mut rx = self.serving_url.subscribe();
        match rx.wait_for(|value| value.is_some()).await {
            Ok(guard) => guard.clone().unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    pub fn auth(&self) -> &AuthContext {
        &self.auth
    }

    pub fn bus(&self) -> &dyn EventBus {
        self.bus.as_ref()
    }

    pub fn publish_event(&self, event: DomainEvent) -> crate::bus::EventEnvelope {
        self.bus.publish(event)
    }

    fn read_state(&self) -> std::sync::RwLockReadGuard<'_, StoredState> {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_state(&self) -> std::sync::RwLockWriteGuard<'_, StoredState> {
        self.state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn title_find(&self, input: TitleFindInput) -> TitleFindOutput {
        let state = self.read_state();
        let needle = input.query.to_lowercase();
        let limit = input.limit.unwrap_or(20) as usize;
        let mut items: Vec<TitleMatch> = state
            .titles
            .values()
            .filter(|title| {
                title.name.to_lowercase().contains(&needle)
                    && input.kind.is_none_or(|kind| title.kind == kind)
                    && input.year.is_none_or(|year| title.year == Some(year))
            })
            .take(limit)
            .map(|title| TitleMatch {
                title_id: title.title_id.clone(),
                kind: title.kind,
                name: title.name.clone(),
                year: title.year,
                external_ids: title.external_ids.clone(),
                in_library: true,
                monitored: title.monitored,
                streamable: state
                    .streams
                    .get(&title.title_id)
                    .is_some_and(|list| !list.is_empty()),
            })
            .collect();

        if items.is_empty() {
            items.push(TitleMatch {
                title_id: format!("ext-{}", slugify(&input.query)),
                kind: input.kind.unwrap_or(MediaKind::Movie),
                name: input.query,
                year: input.year,
                external_ids: ExternalIds::default(),
                in_library: false,
                monitored: false,
                streamable: false,
            });
        }

        TitleFindOutput { items }
    }

    pub fn title_get(&self, input: TitleGetInput) -> Result<TitleGetOutput, TitleGetFailure> {
        let state = self.read_state();
        let Some(title) = state.titles.get(&input.title_id) else {
            return Err(TitleGetFailure::TitleNotFound {
                title_id: input.title_id,
            });
        };
        let files: Vec<MediaFileSummary> = state
            .files
            .values()
            .filter(|file| file.title_id == title.title_id)
            .cloned()
            .collect();
        let file_ids: BTreeSet<&str> = files
            .iter()
            .map(|file| file.media_file_id.as_str())
            .collect();
        let subtitles = state
            .subtitles
            .values()
            .filter(|sub| file_ids.contains(sub.media_file_id.as_str()))
            .cloned()
            .collect();

        Ok(TitleGetOutput {
            title_id: title.title_id.clone(),
            kind: title.kind,
            name: title.name.clone(),
            year: title.year,
            external_ids: title.external_ids.clone(),
            monitored: title.monitored,
            profile_id: Some(title.profile_id.clone()),
            aired_episode_count: title.aired_episode_count,
            seasons: title.seasons.clone(),
            episodes: title.episodes.clone(),
            files,
            subtitles,
            history: title.history.clone(),
        })
    }

    pub fn library_add(
        &self,
        input: LibraryAddInput,
    ) -> Result<LibraryAddOutput, LibraryAddFailure> {
        let mut state = self.write_state();
        if state.titles.contains_key(&input.title_id) {
            return Err(LibraryAddFailure::AlreadyInLibrary {
                title_id: input.title_id,
            });
        }
        let profile_id = input
            .profile_id
            .unwrap_or_else(|| "default-1080p".to_owned());
        if !state.profiles.contains_key(&profile_id) {
            return Err(LibraryAddFailure::ProfileNotFound { profile_id });
        }
        let monitored = input.monitored.unwrap_or(true);
        let seasons = input
            .seasons
            .unwrap_or_default()
            .into_iter()
            .map(|season_number| SeasonSummary {
                season_number,
                monitored,
            })
            .collect::<Vec<_>>();
        let episodes = if matches!(input.kind, MediaKind::Series | MediaKind::Anime) {
            vec![EpisodeSummary {
                episode_id: format!("{}-s01e01", input.title_id),
                season_number: 1,
                episode_number: 1,
                absolute_number: (input.kind == MediaKind::Anime).then_some(1),
                name: Some("Episode 1".to_owned()),
                air_date: None,
                monitored,
                canon_status: CanonStatus::Canon,
            }]
        } else {
            Vec::new()
        };
        let title_id = input.title_id.clone();
        state.titles.insert(
            title_id.clone(),
            StoredTitle {
                title_id: title_id.clone(),
                kind: input.kind,
                name: input.name.clone(),
                year: input.year,
                external_ids: ExternalIds::default(),
                monitored,
                profile_id: profile_id.clone(),
                aired_episode_count: (!episodes.is_empty()).then_some(episodes.len() as u32),
                seasons,
                episodes,
                history: vec![HistoryEntry {
                    event: "library.added".to_owned(),
                    timestamp: now_rfc3339(),
                    summary: format!("Added {}", input.name),
                }],
            },
        );
        Ok(LibraryAddOutput {
            title_id,
            monitored,
            profile_id,
            search_queued: input.search_now.unwrap_or(false),
        })
    }

    pub fn library_list(&self, input: LibraryListInput) -> LibraryListOutput {
        let state = self.read_state();
        let limit = input.limit.unwrap_or(50) as usize;
        let filtered: Vec<LibraryItemSummary> = state
            .titles
            .values()
            .filter(|title| {
                input.kind.is_none_or(|kind| title.kind == kind)
                    && input
                        .monitored
                        .is_none_or(|monitored| title.monitored == monitored)
                    && input
                        .cursor
                        .as_deref()
                        .is_none_or(|cursor| title.title_id.as_str() > cursor)
            })
            .map(|title| LibraryItemSummary {
                title_id: title.title_id.clone(),
                kind: title.kind,
                name: title.name.clone(),
                year: title.year,
                monitored: title.monitored,
                profile_id: title.profile_id.clone(),
                file_count: state
                    .files
                    .values()
                    .filter(|file| file.title_id == title.title_id)
                    .count() as u32,
            })
            .collect();

        let has_more = filtered.len() > limit;
        let items: Vec<LibraryItemSummary> = filtered.into_iter().take(limit).collect();
        let next_cursor = has_more
            .then(|| items.last().map(|item| item.title_id.clone()))
            .flatten();

        LibraryListOutput { items, next_cursor }
    }

    pub fn library_status(
        &self,
        input: LibraryStatusInput,
    ) -> Result<LibraryStatusOutput, LibraryStatusFailure> {
        let state = self.read_state();
        if let Some(title_id) = input.title_id.as_ref()
            && !state.titles.contains_key(title_id)
        {
            return Err(LibraryStatusFailure::TitleNotFound {
                title_id: title_id.clone(),
            });
        }

        let items = state
            .files
            .values()
            .filter(|file| {
                input
                    .title_id
                    .as_deref()
                    .is_none_or(|id| file.title_id == id)
            })
            .map(|file| {
                let (subtitles, missing_languages, ready) = compute_file_readiness(&state, file);
                FileReadinessStatus {
                    title_id: file.title_id.clone(),
                    media_file_id: file.media_file_id.clone(),
                    path: file.path.clone(),
                    ready,
                    audio_languages: file.audio_languages.clone(),
                    subtitles,
                    missing_languages,
                }
            })
            .collect();

        Ok(LibraryStatusOutput { items })
    }

    pub fn library_remove(
        &self,
        input: LibraryRemoveInput,
    ) -> Result<LibraryRemoveOutput, LibraryRemoveFailure> {
        let mut state = self.write_state();
        if state.titles.remove(&input.title_id).is_none() {
            return Err(LibraryRemoveFailure::TitleNotFound {
                title_id: input.title_id,
            });
        }
        let delete_files = input.delete_files.unwrap_or(false);
        let cancel_downloads = input.cancel_downloads.unwrap_or(true);

        let removed_file_ids: Vec<String> = state
            .files
            .iter()
            .filter(|(_, file)| file.title_id == input.title_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut removed_from_jellyfin = false;
        for file_id in &removed_file_ids {
            if let Some(file) = state.files.remove(file_id)
                && file.jellyfin_item_id.is_some()
            {
                removed_from_jellyfin = true;
            }
        }
        let file_id_set: BTreeSet<&str> = removed_file_ids.iter().map(String::as_str).collect();
        state
            .subtitles
            .retain(|_, sub| !file_id_set.contains(sub.media_file_id.as_str()));

        let mut cancelled_downloads = 0;
        if cancel_downloads {
            let matching_downloads: Vec<String> = state
                .downloads
                .iter()
                .filter(|(_, dl)| dl.title_id.as_deref() == Some(input.title_id.as_str()))
                .map(|(id, _)| id.clone())
                .collect();
            for id in matching_downloads {
                state.downloads.remove(&id);
                cancelled_downloads += 1;
            }
        }

        Ok(LibraryRemoveOutput {
            title_id: input.title_id,
            removed_from_db: true,
            deleted_files: if delete_files {
                removed_file_ids.len() as u32
            } else {
                0
            },
            removed_from_jellyfin,
            cancelled_downloads,
        })
    }

    pub fn library_import(
        &self,
        input: LibraryImportInput,
    ) -> Result<LibraryImportOutput, LibraryImportFailure> {
        let mut state = self.write_state();
        let Some(title) = state.titles.get(&input.title_id).cloned() else {
            return Err(LibraryImportFailure::TitleNotFound {
                title_id: input.title_id,
            });
        };
        let media_file_id = state.alloc_id("file");
        let destination_path = match (input.season, input.episode) {
            (Some(season), Some(episode)) => format!(
                "/media/tv/{}/Season {:02}/{} - S{:02}E{:02}.mkv",
                title.name, season, title.name, season, episode
            ),
            _ => {
                let year_suffix = title
                    .year
                    .map_or(String::new(), |year| format!(" ({year})"));
                format!("/media/movies/{0}{1}/{0}{1}.mkv", title.name, year_suffix)
            }
        };
        let size_bytes = 2_500_000_000;
        let crc32 = Some(0x9f8e_7d6c);
        let jellyfin_item_id = Some(format!("jf-{media_file_id}"));
        state.files.insert(
            media_file_id.clone(),
            MediaFileSummary {
                media_file_id: media_file_id.clone(),
                title_id: input.title_id.clone(),
                path: destination_path.clone(),
                size_bytes,
                crc32,
                jellyfin_item_id: jellyfin_item_id.clone(),
                audio_languages: vec!["en".to_owned()],
            },
        );
        if let Some(stored) = state.titles.get_mut(&input.title_id) {
            stored.history.push(HistoryEntry {
                event: "library.imported".to_owned(),
                timestamp: now_rfc3339(),
                summary: format!("Imported {}", input.source_path),
            });
        }
        drop(state);

        self.bus
            .publish(DomainEvent::LibraryImported(LibraryImportedPayload {
                media_file_id: media_file_id.clone(),
                title_id: input.title_id.clone(),
                path: destination_path.clone(),
                size_bytes,
                crc32,
                jellyfin_item_id,
            }));

        Ok(LibraryImportOutput {
            media_file_id,
            title_id: input.title_id,
            destination_path,
            size_bytes,
            crc32,
            jellyfin_notified: true,
        })
    }

    pub fn download_list(&self, input: DownloadListInput) -> DownloadListOutput {
        let state = self.read_state();
        let items = state
            .downloads
            .values()
            .filter(|dl| {
                input.state.is_none_or(|state| dl.state == state)
                    && input
                        .protocol
                        .is_none_or(|protocol| dl.protocol == protocol)
            })
            .cloned()
            .collect();
        DownloadListOutput { items }
    }

    pub fn download_releases(
        &self,
        input: DownloadReleasesInput,
    ) -> Result<DownloadReleasesOutput, DownloadReleasesFailure> {
        let state = self.read_state();
        if !state.titles.contains_key(&input.title_id) {
            return Err(DownloadReleasesFailure::TitleNotFound {
                title_id: input.title_id,
            });
        }
        let include_rejected = input.include_rejected.unwrap_or(false);
        let releases = state
            .releases
            .get(&input.title_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|rel| include_rejected || rel.decision.accepted)
            .collect();
        Ok(DownloadReleasesOutput {
            title_id: input.title_id,
            releases,
        })
    }

    pub fn download_grab(
        &self,
        input: DownloadGrabInput,
    ) -> Result<DownloadGrabOutput, DownloadGrabFailure> {
        let mut state = self.write_state();
        let release = state
            .releases
            .get(&input.title_id)
            .and_then(|list| {
                list.iter()
                    .find(|rel| rel.release_guid == input.release_guid)
                    .cloned()
            })
            .ok_or_else(|| DownloadGrabFailure::ReleaseNotFound {
                release_guid: input.release_guid.clone(),
            })?;

        if !release.decision.accepted && !input.force.unwrap_or(false) {
            return Err(DownloadGrabFailure::RejectedByPolicy {
                rejections: release.decision.rejections,
            });
        }

        let download_id = state.alloc_id("dl");
        let protocol = input.protocol.unwrap_or(DownloadProtocol::RealDebrid);
        let total_bytes = release.size_bytes.unwrap_or(0);
        let item = DownloadItemSummary {
            download_id: download_id.clone(),
            title_id: Some(input.title_id.clone()),
            protocol,
            name: release.title.clone(),
            state: DownloadState::Queued,
            progress_bps: 0,
            total_bytes,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        };
        state.downloads.insert(download_id.clone(), item);
        drop(state);

        self.bus
            .publish(DomainEvent::ReleaseGrabbed(ReleaseGrabbedPayload {
                download_id: download_id.clone(),
                title_id: input.title_id,
                release_guid: release.release_guid.clone(),
                release_title: release.title,
                indexer_id: release.indexer_id,
                protocol,
                decision: release.decision.clone(),
                reason: "Highest scoring accepted release".to_owned(),
            }));

        Ok(DownloadGrabOutput {
            download_id,
            release_guid: release.release_guid,
            protocol,
            state: DownloadState::Queued,
            decision: release.decision,
        })
    }

    pub fn download_magnet(
        &self,
        input: DownloadMagnetInput,
    ) -> Result<DownloadMagnetOutput, DownloadMagnetFailure> {
        if !input.magnet_uri.starts_with("magnet:?") {
            return Err(DownloadMagnetFailure::InvalidMagnet {
                message: "Magnet URI must start with 'magnet:?'.".to_owned(),
            });
        }
        let mut state = self.write_state();
        let download_id = state.alloc_id("dl");
        let protocol = input.protocol.unwrap_or(DownloadProtocol::BitTorrent);
        state.downloads.insert(
            download_id.clone(),
            DownloadItemSummary {
                download_id: download_id.clone(),
                title_id: input.title_id.clone(),
                protocol,
                name: input.magnet_uri,
                state: DownloadState::Resolving,
                progress_bps: 0,
                total_bytes: 0,
                downloaded_bytes: 0,
                output_path: None,
                error: None,
            },
        );
        drop(state);

        self.bus
            .publish(DomainEvent::DownloadProgressed(DownloadProgressedPayload {
                download_id: download_id.clone(),
                title_id: input.title_id,
                protocol,
                state: DownloadState::Resolving,
                progress_bps: 0,
                downloaded_bytes: 0,
                total_bytes: 0,
            }));

        Ok(DownloadMagnetOutput {
            download_id,
            protocol,
            state: DownloadState::Resolving,
        })
    }

    pub fn download_cancel(
        &self,
        input: DownloadCancelInput,
    ) -> Result<DownloadCancelOutput, DownloadCancelFailure> {
        let mut state = self.write_state();
        let current = state.downloads.get(&input.download_id).ok_or_else(|| {
            DownloadCancelFailure::DownloadNotFound {
                download_id: input.download_id.clone(),
            }
        })?;
        let next = transition_download(current.state, current.protocol, &DownloadEvent::Cancel)
            .map_err(|err| DownloadCancelFailure::InvalidState {
                download_id: input.download_id.clone(),
                state: err.from,
                message: err.to_string(),
            })?;
        let download = state
            .downloads
            .get_mut(&input.download_id)
            .expect("download presence checked");
        download.state = next;
        download.error = Some("Cancelled by client".to_owned());
        let payload = DownloadFailedPayload {
            download_id: download.download_id.clone(),
            title_id: download.title_id.clone(),
            protocol: download.protocol,
            cause: "Cancelled by client".to_owned(),
            rerouted_to_bit_torrent: false,
        };
        drop(state);

        self.bus.publish(DomainEvent::DownloadFailed(payload));

        Ok(DownloadCancelOutput {
            download_id: input.download_id,
            cancelled: true,
            deleted_data: input.delete_data.unwrap_or(false),
        })
    }

    pub fn stream_find(
        &self,
        input: StreamFindInput,
    ) -> Result<StreamFindOutput, StreamFindFailure> {
        let state = self.read_state();
        if !state.titles.contains_key(&input.title_id) {
            return Err(StreamFindFailure::TitleNotFound {
                title_id: input.title_id,
            });
        }
        let streams = state
            .streams
            .get(&input.title_id)
            .cloned()
            .unwrap_or_default();
        Ok(StreamFindOutput {
            title_id: input.title_id,
            streams,
        })
    }

    pub fn indexer_add(
        &self,
        input: IndexerAddInput,
    ) -> Result<IndexerAddOutput, IndexerAddFailure> {
        let mut state = self.write_state();
        if state
            .indexers
            .values()
            .any(|idx| idx.name.eq_ignore_ascii_case(&input.name))
        {
            return Err(IndexerAddFailure::AlreadyExists { name: input.name });
        }
        if input.definition.eq_ignore_ascii_case("unknown") {
            return Err(IndexerAddFailure::DefinitionNotFound {
                definition: input.definition,
            });
        }
        let indexer_id = state.alloc_id("idx");
        let indexer = IndexerSummary {
            indexer_id: indexer_id.clone(),
            name: input.name,
            definition: input.definition,
            base_url: input.base_url,
            priority: input.priority.unwrap_or(50),
            enabled: input.enabled.unwrap_or(true),
            solver_url: input.solver_url,
        };
        state.indexers.insert(indexer_id, indexer.clone());
        Ok(IndexerAddOutput { indexer })
    }

    pub fn indexer_list(&self, input: IndexerListInput) -> IndexerListOutput {
        let state = self.read_state();
        let enabled_only = input.enabled_only.unwrap_or(false);
        let items = state
            .indexers
            .values()
            .filter(|idx| !enabled_only || idx.enabled)
            .cloned()
            .collect();
        IndexerListOutput { items }
    }

    pub fn indexer_test(
        &self,
        input: IndexerTestInput,
    ) -> Result<IndexerTestOutput, IndexerTestFailure> {
        let state = self.read_state();
        if !state.indexers.contains_key(&input.indexer_id) {
            return Err(IndexerTestFailure::IndexerNotFound {
                indexer_id: input.indexer_id,
            });
        }
        Ok(IndexerTestOutput {
            indexer_id: input.indexer_id,
            reachable: true,
            latency_ms: 15,
            sample_count: 1,
        })
    }

    pub fn indexer_search(
        &self,
        input: IndexerSearchInput,
    ) -> Result<IndexerSearchOutput, IndexerSearchFailure> {
        let state = self.read_state();
        if let Some(ids) = input.indexer_ids.as_ref() {
            for id in ids {
                if !state.indexers.contains_key(id) {
                    return Err(IndexerSearchFailure::IndexerNotFound {
                        indexer_id: id.clone(),
                    });
                }
            }
        }
        let needle = input.query.to_lowercase();
        let limit = input.limit.unwrap_or(50) as usize;
        let items = state
            .releases
            .values()
            .flatten()
            .filter(|rel| {
                rel.title.to_lowercase().contains(&needle)
                    && input
                        .indexer_ids
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&rel.indexer_id))
            })
            .take(limit)
            .map(|rel| RawIndexerResult {
                guid: rel.release_guid.clone(),
                indexer_id: rel.indexer_id.clone(),
                title: rel.title.clone(),
                size_bytes: rel.size_bytes,
                seeders: rel.seeders,
                magnet_uri: None,
            })
            .collect();
        Ok(IndexerSearchOutput { items })
    }

    pub fn subtitle_find(
        &self,
        input: SubtitleFindInput,
    ) -> Result<SubtitleFindOutput, SubtitleFindFailure> {
        let state = self.read_state();
        let Some(file) = state.files.get(&input.media_file_id) else {
            return Err(SubtitleFindFailure::MediaFileNotFound {
                media_file_id: input.media_file_id,
            });
        };
        let candidates = input
            .languages
            .into_iter()
            .map(|language| SubtitleCandidateSummary {
                candidate_id: format!("cand-{}-{language}", file.media_file_id),
                provider: "opensubtitles".to_owned(),
                language,
                release_match: file.path.clone(),
                score: 95,
                hearing_impaired: false,
            })
            .collect();
        Ok(SubtitleFindOutput {
            media_file_id: input.media_file_id,
            candidates,
        })
    }

    pub fn subtitle_get(
        &self,
        input: SubtitleGetInput,
    ) -> Result<SubtitleGetOutput, SubtitleGetFailure> {
        let mut state = self.write_state();
        let Some(file) = state.files.get(&input.media_file_id).cloned() else {
            return Err(SubtitleGetFailure::MediaFileNotFound {
                media_file_id: input.media_file_id,
            });
        };
        let (_, _, was_ready) = compute_file_readiness(&state, &file);

        let existing_id = state
            .subtitles
            .values()
            .find(|sub| sub.media_file_id == file.media_file_id && sub.language == input.language)
            .map(|sub| sub.subtitle_id.clone());
        let subtitle_id = existing_id.unwrap_or_else(|| state.alloc_id("sub"));

        let source = if input.extract_embedded.unwrap_or(false) {
            "embedded"
        } else if input.allow_translate.unwrap_or(false) {
            "translated"
        } else {
            "provider"
        };
        let path = format!(
            "{}.{}.srt",
            file.path.trim_end_matches(".mkv"),
            input.language
        );
        let subtitle = SubtitleSummary {
            subtitle_id: subtitle_id.clone(),
            media_file_id: file.media_file_id.clone(),
            language: input.language,
            path,
            source: source.to_owned(),
            verified: true,
            synced: true,
        };
        state.subtitles.insert(subtitle_id, subtitle.clone());

        let (subtitles, _, now_ready) = compute_file_readiness(&state, &file);
        let verified_languages: Vec<String> = subtitles
            .into_iter()
            .filter(|sub| sub.verified)
            .map(|sub| sub.language)
            .collect();
        drop(state);

        if !was_ready && now_ready {
            self.bus
                .publish(DomainEvent::LibraryReady(LibraryReadyPayload {
                    media_file_id: file.media_file_id,
                    title_id: file.title_id,
                    path: file.path,
                    verified_languages,
                }));
        }

        Ok(SubtitleGetOutput {
            subtitle,
            ready: now_ready,
        })
    }

    pub fn subtitle_sync(
        &self,
        input: SubtitleSyncInput,
    ) -> Result<SubtitleSyncOutput, SubtitleSyncFailure> {
        let mut state = self.write_state();
        let Some(sub) = state.subtitles.get_mut(&input.subtitle_id) else {
            return Err(SubtitleSyncFailure::SubtitleFileNotFound {
                subtitle_id: input.subtitle_id,
            });
        };
        sub.synced = true;
        Ok(SubtitleSyncOutput {
            subtitle_id: input.subtitle_id,
            offset_ms: 0,
            mode_used: input.mode.unwrap_or(SubtitleSyncMode::Auto),
            synced: true,
        })
    }

    pub fn subtitle_check(
        &self,
        input: SubtitleCheckInput,
    ) -> Result<SubtitleCheckOutput, SubtitleCheckFailure> {
        let state = self.read_state();
        let Some(sub) = state.subtitles.get(&input.subtitle_id) else {
            return Err(SubtitleCheckFailure::SubtitleFileNotFound {
                subtitle_id: input.subtitle_id,
            });
        };
        Ok(SubtitleCheckOutput {
            subtitle_id: sub.subtitle_id.clone(),
            language: sub.language.clone(),
            passed: sub.verified,
            script_share_pct: if sub.verified { 99 } else { 0 },
            encoding_repaired: false,
            issues: Vec::new(),
        })
    }

    pub fn profile_list(&self) -> ProfileListOutput {
        let state = self.read_state();
        ProfileListOutput {
            items: state.profiles.values().cloned().collect(),
        }
    }

    pub fn profile_set(
        &self,
        input: ProfileSetInput,
    ) -> Result<ProfileSetOutput, ProfileSetFailure> {
        let mut state = self.write_state();
        let profile = QualityProfile {
            profile_id: input.profile_id.clone(),
            name: input.name,
            cutoff: input.cutoff,
            upgrade_allowed: input.upgrade_allowed,
            min_custom_format_score: input.min_custom_format_score,
            wanted_subtitle_languages: input.wanted_subtitle_languages,
        };
        state.profiles.insert(input.profile_id, profile.clone());
        Ok(ProfileSetOutput { profile })
    }

    pub fn policy_list(&self) -> PolicyListOutput {
        let state = self.read_state();
        PolicyListOutput {
            items: state.policies.values().cloned().collect(),
        }
    }

    pub fn policy_set(&self, input: PolicySetInput) -> Result<PolicySetOutput, PolicySetFailure> {
        if !input.rego_source.contains("package ") {
            return Err(PolicySetFailure::InvalidPolicy {
                message: "Rego policy source must declare a package.".to_owned(),
            });
        }
        let mut state = self.write_state();
        let policy = PolicyPack {
            policy_id: input.policy_id.clone(),
            name: input.name,
            kind: input.kind,
            rego_source: input.rego_source,
            enabled: input.enabled,
        };
        state.policies.insert(input.policy_id, policy.clone());
        Ok(PolicySetOutput { policy })
    }

    pub fn health_get(&self) -> HealthGetOutput {
        let state = self.read_state();
        let healthy = state
            .health_issues
            .iter()
            .all(|issue| issue.severity == HealthSeverity::Ok);
        HealthGetOutput {
            healthy,
            issues: state.health_issues.clone(),
        }
    }

    pub fn apply_download_event(
        &self,
        download_id: &str,
        event: DownloadEvent,
    ) -> Result<DownloadState, DownloadTransitionError> {
        let mut state = self.write_state();
        let current = state
            .downloads
            .get(download_id)
            .ok_or(DownloadTransitionError {
                from: DownloadState::Failed,
                event: event.name(),
            })?;
        let next = transition_download(current.state, current.protocol, &event)?;
        let dl = state
            .downloads
            .get_mut(download_id)
            .expect("download presence checked");
        dl.state = next;

        let emitted = match event {
            DownloadEvent::BeginResolve | DownloadEvent::Pause | DownloadEvent::Resume => {
                Some(DomainEvent::DownloadProgressed(DownloadProgressedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: dl.protocol,
                    state: next,
                    progress_bps: dl.progress_bps,
                    downloaded_bytes: dl.downloaded_bytes,
                    total_bytes: dl.total_bytes,
                }))
            }
            DownloadEvent::Progress {
                progress_bps,
                downloaded_bytes,
                total_bytes,
            } => {
                dl.progress_bps = progress_bps.min(10_000);
                dl.downloaded_bytes = downloaded_bytes;
                dl.total_bytes = total_bytes;
                Some(DomainEvent::DownloadProgressed(DownloadProgressedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: dl.protocol,
                    state: next,
                    progress_bps: dl.progress_bps,
                    downloaded_bytes: dl.downloaded_bytes,
                    total_bytes: dl.total_bytes,
                }))
            }
            DownloadEvent::RerouteToBitTorrent { cause } => {
                dl.protocol = DownloadProtocol::BitTorrent;
                dl.error = Some(cause.clone());
                Some(DomainEvent::DownloadFailed(DownloadFailedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: DownloadProtocol::RealDebrid,
                    cause,
                    rerouted_to_bit_torrent: true,
                }))
            }
            DownloadEvent::Complete { output_path } => {
                dl.progress_bps = 10_000;
                dl.downloaded_bytes = dl.total_bytes;
                dl.output_path = Some(output_path.clone());
                Some(DomainEvent::DownloadCompleted(DownloadCompletedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: dl.protocol,
                    output_path,
                    total_bytes: dl.total_bytes,
                }))
            }
            DownloadEvent::StartSeeding => None,
            DownloadEvent::Fail { cause } => {
                dl.error = Some(cause.clone());
                Some(DomainEvent::DownloadFailed(DownloadFailedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: dl.protocol,
                    cause,
                    rerouted_to_bit_torrent: false,
                }))
            }
            DownloadEvent::Cancel => {
                dl.error = Some("Cancelled by client".to_owned());
                Some(DomainEvent::DownloadFailed(DownloadFailedPayload {
                    download_id: dl.download_id.clone(),
                    title_id: dl.title_id.clone(),
                    protocol: dl.protocol,
                    cause: "Cancelled by client".to_owned(),
                    rerouted_to_bit_torrent: false,
                }))
            }
        };
        drop(state);

        if let Some(domain_event) = emitted {
            self.bus.publish(domain_event);
        }
        Ok(next)
    }

    pub fn complete_download(
        &self,
        download_id: &str,
        output_path: String,
    ) -> Result<DownloadState, DownloadTransitionError> {
        self.apply_download_event(download_id, DownloadEvent::Complete { output_path })
    }

    pub fn download_state(&self, download_id: &str) -> Option<DownloadState> {
        self.read_state()
            .downloads
            .get(download_id)
            .map(|dl| dl.state)
    }

    pub async fn migrate_import(
        &self,
        input: MigrateImportInput,
    ) -> RunResult<MigrateImportOutput, MigrateImportFailure> {
        let base = self.import_sources.as_deref();
        let mut cfg = base.cloned().unwrap_or_default();

        cfg.radarr = resolve_trusted_endpoint("radarr", input.radarr_url, cfg.radarr.as_ref())?;
        cfg.sonarr = resolve_trusted_endpoint("sonarr", input.sonarr_url, cfg.sonarr.as_ref())?;
        cfg.prowlarr =
            resolve_trusted_endpoint("prowlarr", input.prowlarr_url, cfg.prowlarr.as_ref())?;
        cfg.bazarr = resolve_trusted_endpoint("bazarr", input.bazarr_url, cfg.bazarr.as_ref())?;

        cfg.dry_run = input.dry_run.unwrap_or(true);
        if let Some(page_size) = input.page_size {
            cfg.page_size = page_size;
        }

        let report = if cfg.dry_run {
            run_dry_run_import(&cfg).await
        } else if !self.store_is_durable {
            return Err(CallFailure::new(
                Kind::InvalidInput,
                "non-dry-run import requires durable storage (set RUSTARRR_DB_PATH or RUSTARRR_DB_URL)",
            )
            .into());
        } else if let Some(store) = &self.store {
            run_import(store, &cfg).await
        } else {
            return fail(MigrateImportFailure::StoreUnavailable {
                message: "No durable store is attached to AppContext for non-dry-run import."
                    .to_owned(),
            });
        };

        match report {
            Ok(report) => Ok(import_report_to_output(report)),
            Err(err) => fail(match err {
                ImportError::InvalidEndpoint { app, message }
                | ImportError::Http { app, message, .. }
                | ImportError::HttpStatus { app, message, .. }
                | ImportError::Decode { app, message, .. } => {
                    MigrateImportFailure::SourceUnavailable {
                        app: app.to_owned(),
                        message,
                    }
                }
                ImportError::PaginationLimitExceeded {
                    app,
                    url,
                    max_pages,
                } => MigrateImportFailure::SourceUnavailable {
                    app: app.to_owned(),
                    message: format!("pagination at {url} exceeded ceiling of {max_pages} pages"),
                },
                ImportError::PolicyCompile { app, message } => {
                    MigrateImportFailure::PolicyCompileFailed {
                        app: app.to_owned(),
                        message,
                    }
                }
                ImportError::Store(err) => MigrateImportFailure::StoreUnavailable {
                    message: err.to_string(),
                },
            }),
        }
    }

    pub async fn shadow_diff(
        &self,
        input: ShadowDiffInput,
    ) -> Result<ShadowDiffOutput, ShadowDiffFailure> {
        let Some(store) = &self.store else {
            if let Some(run_id) = input.run_id {
                return Err(ShadowDiffFailure::RunNotFound { run_id });
            }
            return Ok(ShadowDiffOutput {
                total_runs: 0,
                total_evaluated: 0,
                total_matches: 0,
                total_divergences: 0,
                total_feed_evaluated: 0,
                total_history_replay_evaluated: 0,
                total_feed_indexers_ok: 0,
                total_feed_indexers_failed: 0,
                feed_errors: Vec::new(),
                by_kind: BTreeMap::new(),
                runs: Vec::new(),
                divergences: Vec::new(),
            });
        };

        let report = build_shadow_diff_report(
            store,
            input.run_id.as_deref(),
            input.app.as_deref(),
            input.limit.map(|n| n as usize),
        )
        .await
        .map_err(|err| ShadowDiffFailure::StoreUnavailable {
            message: err.to_string(),
        })?;

        if let Some(run_id) = input.run_id
            && report.runs.is_empty()
        {
            return Err(ShadowDiffFailure::RunNotFound { run_id });
        }

        Ok(ShadowDiffOutput {
            total_runs: report.total_runs,
            total_evaluated: report.total_evaluated,
            total_matches: report.total_matches,
            total_divergences: report.total_divergences,
            total_feed_evaluated: report.total_feed_evaluated,
            total_history_replay_evaluated: report.total_history_replay_evaluated,
            total_feed_indexers_ok: report.total_feed_indexers_ok,
            total_feed_indexers_failed: report.total_feed_indexers_failed,
            feed_errors: report.feed_errors,
            by_kind: report.by_kind,
            runs: report
                .runs
                .into_iter()
                .map(|run| ShadowRunSummary {
                    run_id: run.id,
                    app: run.app,
                    started_at: run.started_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                    completed_at: run
                        .completed_at
                        .to_rfc3339_opts(SecondsFormat::Millis, true),
                    candidates_evaluated: run.candidates_evaluated,
                    matches: run.matches,
                    divergences: run.divergences,
                    feed_indexers_ok: run.feed_indexers_ok,
                    feed_indexers_failed: run.feed_indexers_failed,
                    feed_errors: run.feed_errors,
                    feed_candidates_evaluated: run.feed_candidates_evaluated,
                    history_replay_candidates_evaluated: run.history_replay_candidates_evaluated,
                })
                .collect(),
            divergences: report
                .divergences
                .into_iter()
                .map(|div| ShadowDivergenceSummary {
                    divergence_id: div.id,
                    run_id: div.run_id,
                    app: div.app,
                    target_kind: div.target_kind,
                    target_id: div.target_id,
                    release_title: div.release_title,
                    rustarrr_decision: div.rustarrr_decision,
                    legacy_action: div.legacy_action,
                    divergence_kind: div.divergence_kind,
                    score: div.score,
                    matched_rules: div
                        .matched_rules
                        .into_iter()
                        .map(|r| RuleScore {
                            rule_name: r.rule_name,
                            score: r.score,
                        })
                        .collect(),
                    rejections: div.rejections,
                    recorded_at: div.recorded_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                })
                .collect(),
        })
    }
}

fn resolve_trusted_endpoint(
    app: &str,
    override_url: Option<String>,
    trusted: Option<&AppEndpointConfig>,
) -> Result<Option<AppEndpointConfig>, CallFailure> {
    let Some(override_url) = override_url else {
        return Ok(trusted.cloned());
    };
    let Some(trusted) = trusted else {
        return Err(CallFailure::new(
            Kind::InvalidInput,
            format!(
                "No trusted endpoint is configured for '{app}'; refusing to bind credentials to caller-supplied URL."
            ),
        ));
    };
    if !same_origin(&override_url, &trusted.base_url) {
        return Err(CallFailure::new(
            Kind::InvalidInput,
            format!("Override URL origin does not match trusted configured endpoint for '{app}'."),
        ));
    }
    Ok(Some(AppEndpointConfig::new(
        override_url,
        trusted.api_key.expose(),
    )))
}

fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn load_endpoint_from_env(url_var: &str, key_var: &str) -> Option<AppEndpointConfig> {
    let url = env_non_empty(url_var)?;
    let key = env_non_empty(key_var)?;
    Some(AppEndpointConfig::new(url, key))
}

fn load_import_sources_from_env() -> Option<ImportConfig> {
    let radarr = load_endpoint_from_env("RADARR_URL", "RADARR_API_KEY");
    let sonarr = load_endpoint_from_env("SONARR_URL", "SONARR_API_KEY");
    let prowlarr = load_endpoint_from_env("PROWLARR_URL", "PROWLARR_API_KEY");
    let bazarr = load_endpoint_from_env("BAZARR_URL", "BAZARR_API_KEY");
    if radarr.is_none() && sonarr.is_none() && prowlarr.is_none() && bazarr.is_none() {
        return None;
    }
    Some(ImportConfig {
        radarr,
        sonarr,
        prowlarr,
        bazarr,
        ..ImportConfig::default()
    })
}

fn parse_shadow_mode_value(raw: &str) -> Result<bool, StoreError> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "" | "false" | "0" | "no" | "off" => Ok(false),
        "true" | "1" | "yes" | "on" => Ok(true),
        _ => Err(StoreError::InvalidInput(format!(
            "invalid RUSTARRR_SHADOW_MODE value '{trimmed}' (expected true or false)"
        ))),
    }
}

fn shadow_mode_from_env() -> Result<bool, StoreError> {
    match std::env::var("RUSTARRR_SHADOW_MODE") {
        Ok(val) => parse_shadow_mode_value(&val),
        Err(_) => Ok(false),
    }
}

fn validate_websocket_db_url(raw: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    let parsed = url::Url::parse(trimmed)
        .map_err(|err| StoreError::InvalidInput(format!("invalid RUSTARRR_DB_URL: {err}")))?;
    match parsed.scheme() {
        "ws" | "wss" if parsed.host_str().is_some() => Ok(trimmed.to_owned()),
        other => Err(StoreError::InvalidInput(format!(
            "RUSTARRR_DB_URL must use ws:// or wss:// scheme with a host (got '{other}')"
        ))),
    }
}

async fn open_store_from_env() -> Result<(Store, bool), StoreError> {
    if let Some(ws_url) = env_non_empty("RUSTARRR_DB_URL") {
        let validated = validate_websocket_db_url(&ws_url)?;
        let mut cfg = StoreConfig::websocket(validated);
        if let Some(ns) = env_non_empty("RUSTARRR_DB_NAMESPACE") {
            cfg.namespace = ns;
        }
        if let Some(db) = env_non_empty("RUSTARRR_DB_NAME") {
            cfg.database = db;
        }
        if let Some(token) = env_non_empty("RUSTARRR_DB_TOKEN") {
            cfg = cfg.with_credentials(StoreCredentials::Token(token));
        } else if let (Some(username), Some(password)) = (
            env_non_empty("RUSTARRR_DB_USER"),
            env_non_empty("RUSTARRR_DB_PASS"),
        ) {
            cfg = cfg.with_credentials(StoreCredentials::Root { username, password });
        }
        return Ok((Store::open(&cfg).await?, true));
    }
    if let Some(db_path) = env_non_empty("RUSTARRR_DB_PATH") {
        return Ok((Store::connect_surrealkv(db_path).await?, true));
    }
    Ok((Store::connect_memory().await?, false))
}

fn convert_cat(count: CategoryCount) -> ImportCategoryCount {
    ImportCategoryCount {
        source: count.source,
        persisted: count.persisted,
        matched: count.matched,
    }
}

fn import_report_to_output(report: ImportReport) -> MigrateImportOutput {
    MigrateImportOutput {
        dry_run: report.dry_run,
        zero_loss: report.zero_loss,
        movies: convert_cat(report.movies),
        series: convert_cat(report.series),
        seasons: convert_cat(report.seasons),
        episodes: convert_cat(report.episodes),
        media_files: convert_cat(report.media_files),
        subtitles: convert_cat(report.subtitles),
        indexers: convert_cat(report.indexers),
        profiles: convert_cat(report.profiles),
        custom_formats: convert_cat(report.custom_formats),
        rule_packs: convert_cat(report.rule_packs),
        history_entries: convert_cat(report.history_entries),
        blocklist_entries: convert_cat(report.blocklist_entries),
        compiled_packs: report
            .compiled_packs
            .into_iter()
            .map(|p| ImportCompiledPackSummary {
                app: p.app,
                pack_id: p.pack_id,
                custom_format_count: p.custom_format_count,
                compiled_ok: p.compiled_ok,
                error: p.error,
            })
            .collect(),
        discrepancies: report.discrepancies,
        warnings: report.warnings,
    }
}

fn compute_file_readiness(
    state: &StoredState,
    file: &MediaFileSummary,
) -> (Vec<SubtitleSummary>, Vec<String>, bool) {
    let wanted = state
        .titles
        .get(&file.title_id)
        .and_then(|title| state.profiles.get(&title.profile_id))
        .map(|profile| profile.wanted_subtitle_languages.as_slice())
        .unwrap_or(&[]);
    let subtitles: Vec<SubtitleSummary> = state
        .subtitles
        .values()
        .filter(|sub| sub.media_file_id == file.media_file_id)
        .cloned()
        .collect();
    let missing_languages: Vec<String> = wanted
        .iter()
        .filter(|lang| {
            !subtitles
                .iter()
                .any(|sub| &sub.language == *lang && sub.verified)
        })
        .cloned()
        .collect();
    let ready = missing_languages.is_empty();
    (subtitles, missing_languages, ready)
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn slugify(input: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::{parse_shadow_mode_value, validate_websocket_db_url};

    #[test]
    fn db_url_validation_rejects_mem_and_non_ws_schemes() {
        assert!(validate_websocket_db_url("mem://").is_err());
        assert!(validate_websocket_db_url("surrealkv:///tmp/db").is_err());
        assert!(validate_websocket_db_url("http://127.0.0.1:8000").is_err());
        assert!(validate_websocket_db_url("ws://").is_err());
        assert!(validate_websocket_db_url("ws://127.0.0.1:8000").is_ok());
        assert!(validate_websocket_db_url("wss://db.example.invalid:8443").is_ok());
    }

    #[test]
    fn shadow_mode_parser_accepts_booleans_and_rejects_typos() {
        assert!(!parse_shadow_mode_value("").unwrap());
        assert!(!parse_shadow_mode_value("false").unwrap());
        assert!(!parse_shadow_mode_value("0").unwrap());
        assert!(parse_shadow_mode_value("true").unwrap());
        assert!(parse_shadow_mode_value("TRUE").unwrap());
        assert!(parse_shadow_mode_value("1").unwrap());
        assert!(parse_shadow_mode_value("tru").is_err());
        assert!(parse_shadow_mode_value("enabled").is_err());
    }
}
