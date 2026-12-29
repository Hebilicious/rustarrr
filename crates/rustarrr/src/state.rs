use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use acid_cat_core::{CallFailure, Kind, RunResult, fail};
use chrono::{SecondsFormat, Utc};
use futures::stream::{FuturesUnordered, StreamExt};
use rustarrr_domain::{
    CanonStatus as DomainCanonStatus, DownloadClient, DownloadItem,
    DownloadProtocol as DomainProtocol, DownloadRequest, Episode, ExtensionError,
    ExternalIds as DomainExternalIds, Indexer, IndexerQuery, IndexerRelease,
    MediaKind as DomainMediaKind, MetadataQuery, MetadataSource, Season, SubtitleCandidate,
    SubtitleProvider, SubtitleQuery, Title,
};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadError, DownloadOrchestrator, OrchestratorState,
    PayloadExpectation, QBittorrentClient, QBittorrentConfig, RealDebridClient, RealDebridConfig,
    StartDownloadSpec,
};
use rustarrr_import::{
    ImportError as MediaImportError, ImportMode, ImportOutcome, ImportRequest, ImportRoots,
    ImportRunner, JellyfinClient, JellyfinConfig, JellyfinProviderId, LibraryDeleter, MediaNaming,
    PackImportItem, PackImportOutcome, PackImportRequest, discover_importable_media_files,
    ensure_contained_in_any_root,
};
use rustarrr_indexers::{BackoffState, DefinitionLoader, IndexerOutcome};
use rustarrr_meta::{
    AniListConfig, AniListProvider, AnimeEpisodeMap, FribbClient, MetadataRouter,
    MetadataRouterConfig, RadarrProxyConfig, RadarrProxyProvider, SkyHookConfig, SkyHookProvider,
    SurrealMetadataCache, TmdbConfig, TmdbProvider, TvdbConfig, TvdbProvider, XemClient,
};
use rustarrr_parse::parse_release;
use rustarrr_store::{
    DeleteScope, HistoryEntryRecord, IndexerRecord, MediaTarget, MetadataCacheEntry, ProfileRecord,
    ReleaseEvaluationInput as StoreReleaseEvaluationInput, RulePackRecord, Store, StoreConfig,
    StoreCredentials, StoreError, StoreResult,
};
use rustarrr_subtitles::{
    GuardConfig, LlmTranslator, LlmTranslatorConfig, OpenSubtitlesConfig, OpenSubtitlesProvider,
    SubdlConfig, SubdlProvider, SubtitlePipeline, SubtitlePipelineConfig, SyncConfig,
    align_cues_to_audio, align_cues_to_reference, analyze_script, compute_opensubtitles_hash,
    decode_and_repair_subtitle, extract_embedded_subtitle, format_srt, normalize_language_code,
    parse_subtitles, verify_script_share,
};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock, watch};

use crate::bus::{DomainEvent, EventBus, EventEnvelope, StoreEventBus};
use crate::config::{DaemonSectionConfig, RustarrrConfig};
use crate::engines::{
    DerivedExistingRelease, EffectiveQualityProfile, IndexerRuntime, ReleaseEvalContext,
    build_scoring_engine_for_profile, compute_wanted_seasons, default_native_anime_profile_record,
    default_native_media_profile_record, default_native_rule_packs, default_profile_record,
    derive_existing_release, effective_aired_episode_count, enrich_from_metadata_router,
    evaluate_release_for_title_with_context, external_ids_overlap, external_match_title_id,
    from_domain_decision, from_domain_download_state, from_domain_episode,
    from_domain_external_ids, from_domain_health_issue, from_domain_kind, from_domain_media_file,
    from_domain_protocol, from_domain_subtitle, indexer_record_to_schema,
    instantiate_indexer_from_record, parse_external_ids_from_title_id,
    payload_expectation_for_release, profile_record_to_effective_profile, profile_record_to_schema,
    recorded_release_title_for_media_file, resolve_builtin_policy_source, rule_pack_to_schema,
    select_existing_media_file_for_release, to_domain_kind, to_domain_protocol,
    validate_policy_source,
};
use crate::importer::{
    AppEndpointConfig, CategoryCount, ImportConfig, ImportError, ImportReport, run_dry_run_import,
    run_import, same_origin,
};
use crate::schema::{
    CachedStream, DownloadCancelFailure, DownloadCancelInput, DownloadCancelOutput,
    DownloadGrabFailure, DownloadGrabInput, DownloadGrabOutput, DownloadItemSummary,
    DownloadListInput, DownloadListOutput, DownloadMagnetFailure, DownloadMagnetInput,
    DownloadMagnetOutput, DownloadProtocol, DownloadReleasesFailure, DownloadReleasesInput,
    DownloadReleasesOutput, DownloadState, EvaluatedRelease, FileReadinessStatus, HealthGetFailure,
    HealthGetOutput, HealthIssue, HealthSeverity, HistoryEntry, ImportCategoryCount,
    ImportCompiledPackSummary, ImportedFileSummary, IndexerAddFailure, IndexerAddInput,
    IndexerAddOutput, IndexerListFailure, IndexerListInput, IndexerListOutput,
    IndexerSearchFailure, IndexerSearchInput, IndexerSearchOutput, IndexerTestFailure,
    IndexerTestInput, IndexerTestOutput, LibraryAddFailure, LibraryAddInput, LibraryAddOutput,
    LibraryImportFailure, LibraryImportInput, LibraryImportOutput, LibraryItemSummary,
    LibraryListFailure, LibraryListInput, LibraryListOutput, LibraryRemoveFailure,
    LibraryRemoveInput, LibraryRemoveOutput, LibraryStatusFailure, LibraryStatusInput,
    LibraryStatusOutput, MediaKind, MigrateImportFailure, MigrateImportInput, MigrateImportOutput,
    PolicyListFailure, PolicyListOutput, PolicyPack, PolicySetFailure, PolicySetInput,
    PolicySetOutput, ProfileListFailure, ProfileListOutput, ProfileSetFailure, ProfileSetInput,
    ProfileSetOutput, RawIndexerResult, RuleScore, SeasonSummary, ShadowDiffFailure,
    ShadowDiffInput, ShadowDiffOutput, ShadowDivergenceSummary, ShadowRunSummary,
    StreamFindFailure, StreamFindInput, StreamFindOutput, SubtitleCandidateSummary,
    SubtitleCheckFailure, SubtitleCheckInput, SubtitleCheckOutput, SubtitleFindFailure,
    SubtitleFindInput, SubtitleFindOutput, SubtitleGetFailure, SubtitleGetInput, SubtitleGetOutput,
    SubtitleSyncFailure, SubtitleSyncInput, SubtitleSyncMode, SubtitleSyncOutput, TitleFindFailure,
    TitleFindInput, TitleFindOutput, TitleGetFailure, TitleGetInput, TitleGetOutput, TitleMatch,
};
use crate::shadow::build_shadow_diff_report;
use crate::streams::{
    CheckOutcome, StreamQueryReport, StreamResolver, is_http_playback_url, normalize_imdb_id,
    stream_cache_key,
};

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

struct AlreadyHandledDownloads;

impl DownloadClient for AlreadyHandledDownloads {
    fn id(&self) -> &str {
        "already-handled-downloads"
    }

    fn submit<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _request: &'life1 DownloadRequest,
    ) -> Pin<Box<dyn Future<Output = Result<DownloadItem, ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async {
            Err(ExtensionError::Unavailable {
                message: "no remote download client configured".to_owned(),
            })
        })
    }

    fn list<'life0, 'async_trait>(
        &'life0 self,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<DownloadItem>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn cancel<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _id: &'life1 str,
        _delete_files: bool,
    ) -> Pin<Box<dyn Future<Output = Result<(), ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(()) })
    }
}

struct SingleCandidateSubtitleProvider {
    candidate_id: String,
    language: String,
    inner: Arc<dyn SubtitleProvider>,
}

impl SubtitleProvider for SingleCandidateSubtitleProvider {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _query: &'life1 SubtitleQuery,
    ) -> Pin<
        Box<
            dyn Future<Output = Result<Vec<SubtitleCandidate>, ExtensionError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let cand = SubtitleCandidate {
            id: self.candidate_id.clone(),
            provider: self.inner.id().to_owned(),
            language: self.language.clone(),
            release_name: None,
            hearing_impaired: false,
            hash_matched: true,
            score: 100,
        };
        Box::pin(async move { Ok(vec![cand]) })
    }

    fn download<'life0, 'life1, 'async_trait>(
        &'life0 self,
        candidate_id: &'life1 str,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.download(candidate_id)
    }
}

#[derive(Clone, Debug)]
struct StreamTargetHint {
    kind: DomainMediaKind,
    imdb_id: Option<String>,
}

struct ResolvedStreamTarget {
    title_id: String,
    kind: DomainMediaKind,
    imdb_id: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
}

#[derive(Clone)]
pub struct AppContext {
    store: Arc<Store>,
    store_is_durable: bool,
    bus: Arc<StoreEventBus>,
    auth: AuthContext,
    tokens: Arc<RwLock<TokenRegistry>>,
    serving_url: Arc<watch::Sender<Option<String>>>,
    shadow_mode: bool,
    jellyfin_provider_id_tags: bool,
    daemon_config: DaemonSectionConfig,
    import_sources: Option<Arc<ImportConfig>>,
    metadata_router: Option<Arc<MetadataRouter>>,
    indexers: Arc<AsyncRwLock<IndexerRuntime>>,
    backoff_persist_lock: Arc<AsyncMutex<()>>,
    target_grab_locks: Arc<std::sync::Mutex<BTreeSet<String>>>,
    download_orchestrator: Option<Arc<DownloadOrchestrator>>,
    download_clients: Arc<HashMap<DomainProtocol, Arc<dyn DownloadClient>>>,
    download_poll_interval: Duration,
    import_roots: Option<ImportRoots>,
    media_server: Option<Arc<JellyfinClient>>,
    subtitle_providers: Arc<Vec<Arc<dyn SubtitleProvider>>>,
    subtitle_translator: Option<Arc<LlmTranslator>>,
    subtitle_cache_dir: PathBuf,
    stream_resolver: Option<Arc<StreamResolver>>,
    stream_target_hints: Arc<RwLock<HashMap<String, StreamTargetHint>>>,
    stream_cache_locks: Arc<AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    startup_issues: Arc<RwLock<BTreeMap<String, HealthIssue>>>,
    next_id: Arc<AtomicU64>,
}

impl AppContext {
    pub async fn from_store(store: Arc<Store>, store_is_durable: bool) -> StoreResult<Self> {
        let bus = Arc::new(StoreEventBus::start(Arc::clone(&store)).await?);
        let (serving_url, _) = watch::channel(None);
        let cache_dir = std::env::temp_dir().join("rustarrr-subtitle-cache");
        let ctx = Self {
            store,
            store_is_durable,
            bus,
            auth: AuthContext::local_operator(),
            tokens: Arc::new(RwLock::new(TokenRegistry::new())),
            serving_url: Arc::new(serving_url),
            shadow_mode: false,
            jellyfin_provider_id_tags: true,
            daemon_config: DaemonSectionConfig::default(),
            import_sources: None,
            metadata_router: None,
            indexers: Arc::new(AsyncRwLock::new(IndexerRuntime::new(
                Duration::from_secs(30),
                None,
            ))),
            backoff_persist_lock: Arc::new(AsyncMutex::new(())),
            target_grab_locks: Arc::new(std::sync::Mutex::new(BTreeSet::new())),
            download_orchestrator: None,
            download_clients: Arc::new(HashMap::new()),
            download_poll_interval: Duration::from_secs(5),
            import_roots: None,
            media_server: None,
            subtitle_providers: Arc::new(Vec::new()),
            subtitle_translator: None,
            subtitle_cache_dir: cache_dir,
            stream_resolver: None,
            stream_target_hints: Arc::new(RwLock::new(HashMap::new())),
            stream_cache_locks: Arc::new(AsyncMutex::new(HashMap::new())),
            startup_issues: Arc::new(RwLock::new(BTreeMap::new())),
            next_id: Arc::new(AtomicU64::new(100)),
        };
        Ok(ctx)
    }

    pub async fn in_memory() -> StoreResult<Self> {
        let store = Arc::new(Store::connect_memory().await?);
        Self::from_store(store, false).await
    }

    pub async fn from_env_async() -> Result<Self, StoreError> {
        let config =
            RustarrrConfig::load(None).map_err(|err| StoreError::InvalidInput(err.to_string()))?;
        Self::from_config_async(&config).await
    }

    pub async fn from_config_async(config: &RustarrrConfig) -> Result<Self, StoreError> {
        let (store, is_durable) = open_store_from_config(config).await?;
        let store = Arc::new(store);
        let mut ctx = Self::from_store(Arc::clone(&store), is_durable)
            .await?
            .with_shadow_mode(config.shadow_mode)
            .with_jellyfin_provider_id_tags(config.import.jellyfin_provider_id_tags)
            .with_daemon_config(config.daemon.clone())
            .with_download_poll_interval(Duration::from_secs(config.downloads.poll_interval_secs));

        if let Some(token) = &config.api_token
            && !token.is_empty()
        {
            ctx.register_token(token.expose().to_owned(), AuthContext::local_operator());
        }
        if let Some(import_cfg) = build_import_sources_from_config(config) {
            ctx = ctx.with_import_sources(import_cfg);
        }
        if let Some(router) = build_metadata_router_from_config(config, &store)? {
            ctx = ctx.with_metadata_router(Arc::new(router));
        }
        if !config.import.library_roots.is_empty() || !config.import.download_roots.is_empty() {
            ctx = ctx.with_import_roots(ImportRoots::new(
                config.import.library_roots.clone(),
                config.import.download_roots.clone(),
            ));
        }
        if let Some(jf) = build_jellyfin_from_config(config)? {
            ctx = ctx.with_media_server(Arc::new(jf));
        }
        if let Some(cache_dir) = &config.subtitles.cache_dir {
            ctx = ctx.with_subtitle_cache_dir(cache_dir.clone());
        }
        let sub_providers = build_subtitle_providers_from_config(config)?;
        if !sub_providers.is_empty() {
            ctx = ctx.with_subtitle_providers(sub_providers);
        }
        if let Some(translator) = build_subtitle_translator_from_config(config)? {
            ctx = ctx.with_subtitle_translator(Arc::new(translator));
        }
        if !config.streams.addon_urls.is_empty() {
            match StreamResolver::from_config(&config.streams) {
                Ok(resolver) => {
                    ctx = ctx.with_stream_resolver(Arc::new(resolver));
                }
                Err(cause) => {
                    ctx.record_startup_issue(HealthIssue {
                        component: "streams:init".to_owned(),
                        severity: HealthSeverity::Error,
                        cause,
                        retry_after: None,
                    });
                }
            }
        }
        let (dl_backend, dl_init_issues) = build_downloads_from_config(config, &store).await?;
        for issue in dl_init_issues {
            ctx.record_startup_issue(issue);
        }
        if let Some(backend) = dl_backend {
            ctx = ctx.with_download_backend(Arc::new(backend.orchestrator), backend.clients);
            ctx.resume_downloads_if_allowed().await;
        }
        if let Some(def_dir) = &config.indexers.cardigann_cache_dir {
            let loader = DefinitionLoader::new(Some(def_dir.clone()), Duration::from_secs(30))
                .map_err(|err| {
                    StoreError::InvalidInput(format!(
                        "failed to initialize Cardigann loader: {err}"
                    ))
                })?;
            ctx.set_definition_loader(loader).await;
        }
        if !config.shadow_mode {
            let _ = ctx.seed_native_defaults().await;
        }
        ctx.sync_indexers_from_store().await;

        Ok(ctx)
    }

    pub async fn seed_native_defaults(&self) -> StoreResult<()> {
        if self.store.list_rule_packs().await?.is_empty() {
            for pack in default_native_rule_packs() {
                self.store.upsert_rule_pack(&pack).await?;
            }
        }
        if self.store.list_profiles().await?.is_empty() {
            self.store
                .upsert_profile(&default_native_media_profile_record())
                .await?;
            self.store
                .upsert_profile(&default_native_anime_profile_record())
                .await?;
        }
        Ok(())
    }

    pub async fn resume_downloads_if_allowed(&self) {
        if self.shadow_mode {
            return;
        }
        let Some(orch) = &self.download_orchestrator else {
            return;
        };
        match orch.resume_from_store().await {
            Ok(_) => self.clear_startup_issue("download:recovery"),
            Err(err) => self.record_startup_issue(HealthIssue {
                component: "download:recovery".to_owned(),
                severity: HealthSeverity::Error,
                cause: format!("Failed resuming persisted downloads: {err}"),
                retry_after: None,
            }),
        }
    }

    pub async fn poll_downloads_once(&self) {
        if self.shadow_mode {
            return;
        }
        let Some(orch) = &self.download_orchestrator else {
            return;
        };
        let snapshots = orch.list_snapshots().await;
        for snap in snapshots {
            if matches!(
                snap.state,
                OrchestratorState::Completed
                    | OrchestratorState::Failed
                    | OrchestratorState::Cancelled
                    | OrchestratorState::Imported
            ) {
                continue;
            }
            if self
                .store
                .get_download(&snap.download_id)
                .await
                .ok()
                .flatten()
                .is_none()
            {
                continue;
            }
            let _ = orch.poll_download(&snap.download_id).await;
        }
    }

    pub fn with_download_poll_interval(&self, interval: Duration) -> Self {
        let mut next = self.clone();
        next.download_poll_interval = interval.max(Duration::from_millis(10));
        next
    }

    pub fn download_poll_interval(&self) -> Duration {
        self.download_poll_interval
    }

    pub(crate) fn record_startup_issue(&self, issue: HealthIssue) {
        self.startup_issues
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(issue.component.clone(), issue);
    }

    pub(crate) fn clear_startup_issue(&self, component: &str) {
        self.startup_issues
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(component);
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn store_bus(&self) -> &Arc<StoreEventBus> {
        &self.bus
    }

    pub async fn shutdown(&self) {
        self.bus.shutdown().await;
    }

    pub fn with_shadow_mode(&self, enabled: bool) -> Self {
        let mut next = self.clone();
        next.shadow_mode = enabled;
        next
    }

    pub fn shadow_mode(&self) -> bool {
        self.shadow_mode
    }

    pub fn with_jellyfin_provider_id_tags(&self, enabled: bool) -> Self {
        let mut next = self.clone();
        next.jellyfin_provider_id_tags = enabled;
        next
    }

    pub fn with_daemon_config(&self, daemon_config: DaemonSectionConfig) -> Self {
        let mut next = self.clone();
        next.daemon_config = daemon_config;
        next
    }

    pub fn daemon_config(&self) -> &DaemonSectionConfig {
        &self.daemon_config
    }

    pub(crate) fn import_sources(&self) -> Option<&Arc<ImportConfig>> {
        self.import_sources.as_ref()
    }

    pub(crate) fn import_roots(&self) -> Option<&ImportRoots> {
        self.import_roots.as_ref()
    }

    pub(crate) fn subtitle_providers(&self) -> &Arc<Vec<Arc<dyn SubtitleProvider>>> {
        &self.subtitle_providers
    }

    pub(crate) fn subtitle_translator(&self) -> Option<&Arc<LlmTranslator>> {
        self.subtitle_translator.as_ref()
    }

    pub(crate) fn subtitle_cache_dir(&self) -> &Path {
        &self.subtitle_cache_dir
    }

    pub(crate) fn indexers_lock(&self) -> &Arc<AsyncRwLock<IndexerRuntime>> {
        &self.indexers
    }

    pub(crate) fn has_download_backend(&self) -> bool {
        self.download_orchestrator.is_some() && !self.download_clients.is_empty()
    }

    pub(crate) fn try_reserve_grab_target(&self, key: String) -> Option<TargetGrabGuard> {
        let mut guard = self
            .target_grab_locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.insert(key.clone()) {
            return None;
        }
        Some(TargetGrabGuard {
            locks: Arc::clone(&self.target_grab_locks),
            key,
        })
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
        let mut next = self.clone();
        next.import_sources = Some(Arc::new(config));
        next
    }

    pub fn with_metadata_router(&self, router: Arc<MetadataRouter>) -> Self {
        let mut next = self.clone();
        next.metadata_router = Some(router);
        next
    }

    pub fn with_import_roots(&self, roots: ImportRoots) -> Self {
        let mut next = self.clone();
        next.import_roots = Some(roots);
        next
    }

    pub fn with_media_server(&self, jellyfin: Arc<JellyfinClient>) -> Self {
        let mut next = self.clone();
        next.media_server = Some(jellyfin);
        next
    }

    pub fn with_download_backend(
        &self,
        orchestrator: Arc<DownloadOrchestrator>,
        clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>>,
    ) -> Self {
        let mut next = self.clone();
        next.download_orchestrator = Some(orchestrator);
        next.download_clients = Arc::new(clients);
        next
    }

    pub fn with_subtitle_providers(&self, providers: Vec<Arc<dyn SubtitleProvider>>) -> Self {
        let mut next = self.clone();
        next.subtitle_providers = Arc::new(providers);
        next
    }

    pub fn with_subtitle_translator(&self, translator: Arc<LlmTranslator>) -> Self {
        let mut next = self.clone();
        next.subtitle_translator = Some(translator);
        next
    }

    pub fn with_subtitle_cache_dir(&self, dir: PathBuf) -> Self {
        let mut next = self.clone();
        next.subtitle_cache_dir = dir;
        next
    }

    pub fn with_stream_resolver(&self, resolver: Arc<StreamResolver>) -> Self {
        let mut next = self.clone();
        next.stream_resolver = Some(resolver);
        next
    }

    fn real_debrid_client(&self) -> Option<&Arc<RealDebridClient>> {
        self.download_orchestrator
            .as_ref()
            .and_then(|orch| orch.real_debrid())
    }

    pub fn with_auth(&self, auth: AuthContext) -> Self {
        let mut next = self.clone();
        next.auth = auth;
        next
    }

    pub async fn register_indexer(&self, indexer: Arc<dyn Indexer>) {
        let mut rt = self.indexers.write().await;
        rt.manager.upsert(indexer);
    }

    pub async fn set_definition_loader(&self, loader: DefinitionLoader) {
        let mut rt = self.indexers.write().await;
        rt.definition_loader = Some(loader);
    }

    pub async fn sync_indexers_from_store(&self) {
        let records = match self.store.list_indexers().await {
            Ok(records) => {
                self.clear_startup_issue("indexer:init");
                records
            }
            Err(err) => {
                self.record_startup_issue(HealthIssue {
                    component: "indexer:init".to_owned(),
                    severity: HealthSeverity::Error,
                    cause: format!("Failed loading indexers from store: {err}"),
                    retry_after: None,
                });
                return;
            }
        };

        let (default_timeout, definition_loader, existing, missing) = {
            let rt = self.indexers.read().await;
            let mut existing = Vec::new();
            let mut missing = Vec::new();
            for record in records {
                if !record.enabled || is_redacted_legacy_indexer(&record) {
                    continue;
                }
                if rt.manager.contains(&record.id) {
                    existing.push(record);
                } else {
                    missing.push(record);
                }
            }
            (
                rt.default_timeout,
                rt.definition_loader.clone(),
                existing,
                missing,
            )
        };

        let shared_loader = if definition_loader.is_some() {
            definition_loader
        } else if missing.iter().any(|record| {
            !matches!(
                record.definition.trim().to_ascii_lowercase().as_str(),
                "torznab" | "knaben" | "subsplease"
            )
        }) {
            DefinitionLoader::new(None, default_timeout).ok()
        } else {
            None
        };

        let instantiated = futures::future::join_all(missing.into_iter().map(|record| {
            let loader = shared_loader.clone();
            async move {
                let result =
                    instantiate_indexer_from_record(&record, default_timeout, loader).await;
                (record, result)
            }
        }))
        .await;

        let mut rt = self.indexers.write().await;
        for record in existing {
            rt.manager
                .seed_backoff(&record.id, record.backoff_until, record.last_error.clone());
        }
        for (record, result) in instantiated {
            if rt.manager.contains(&record.id) {
                continue;
            }
            let component = format!("indexer:{}", record.id);
            match result {
                Ok(instance) => {
                    rt.manager.upsert(instance);
                    self.clear_startup_issue(&component);
                    rt.manager.seed_backoff(
                        &record.id,
                        record.backoff_until,
                        record.last_error.clone(),
                    );
                }
                Err(err) => {
                    self.record_startup_issue(HealthIssue {
                        component,
                        severity: HealthSeverity::Warning,
                        cause: format!("Failed initializing indexer '{}': {err}", record.name),
                        retry_after: None,
                    });
                }
            }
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

    pub async fn publish_event(&self, event: DomainEvent) -> StoreResult<EventEnvelope> {
        self.bus.publish(event).await
    }

    pub(crate) fn alloc_id(&self, prefix: &str) -> String {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let ts = Utc::now().timestamp_millis();
        format!("{prefix}-{ts}-{n}")
    }

    async fn get_cached_streams(&self, cache_key: &str) -> Option<Vec<CachedStream>> {
        let Ok(Some(entry)) = self.store.get_metadata_cache("streams", cache_key).await else {
            return None;
        };
        if entry.expires_at <= Utc::now() {
            return None;
        }
        serde_json::from_str::<Vec<CachedStream>>(&entry.payload).ok()
    }

    async fn put_cached_streams(&self, cache_key: &str, streams: &[CachedStream], ttl: Duration) {
        let Ok(payload) = serde_json::to_string(streams) else {
            return;
        };
        let now = Utc::now();
        let ttl_chrono = chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::minutes(15));
        match self
            .store
            .put_metadata_cache(&MetadataCacheEntry {
                namespace: "streams".to_owned(),
                cache_key: cache_key.to_owned(),
                payload,
                cached_at: now,
                expires_at: now + ttl_chrono,
            })
            .await
        {
            Ok(()) => self.clear_startup_issue("streams:cache"),
            Err(err) => self.record_startup_issue(HealthIssue {
                component: "streams:cache".to_owned(),
                severity: HealthSeverity::Warning,
                cause: format!("Failed persisting stream cache entry: {err}"),
                retry_after: None,
            }),
        }
    }

    async fn stream_cache_lock(&self, key: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.stream_cache_locks.lock().await;
        if locks.len() >= 1024 && !locks.contains_key(key) {
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        Arc::clone(
            locks
                .entry(key.to_owned())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    async fn lookup_cached_streams(
        &self,
        title_id: &str,
        imdb_id: Option<&str>,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> Option<Vec<CachedStream>> {
        let title_key = stream_cache_key(title_id, season, episode);
        if let Some(hit) = self.get_cached_streams(&title_key).await {
            return Some(hit);
        }
        if let Some(imdb) = imdb_id.and_then(normalize_imdb_id) {
            let canonical_key = stream_cache_key(&format!("imdb:{imdb}"), season, episode);
            if canonical_key != title_key
                && let Some(hit) = self.get_cached_streams(&canonical_key).await
            {
                return Some(hit);
            }
            if season.is_none()
                && episode.is_none()
                && title_id != imdb
                && let Some(hit) = self.get_cached_streams(&imdb).await
            {
                return Some(hit);
            }
        }
        None
    }

    fn record_stream_target_hint(&self, title_id: &str, kind: DomainMediaKind, imdb: Option<&str>) {
        let imdb_id = imdb.and_then(normalize_imdb_id);
        let mut guard = self
            .stream_target_hints
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.len() >= 512 && !guard.contains_key(title_id) {
            guard.clear();
        }
        guard.insert(title_id.to_owned(), StreamTargetHint { kind, imdb_id });
    }

    fn get_stream_target_hint(&self, title_id: &str) -> Option<StreamTargetHint> {
        self.stream_target_hints
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(title_id)
            .cloned()
    }

    fn apply_stream_health_outcomes(&self, outcomes: BTreeMap<String, CheckOutcome>) {
        for (component, outcome) in outcomes {
            match outcome {
                CheckOutcome::Skipped => {}
                CheckOutcome::Healthy => self.clear_startup_issue(&component),
                CheckOutcome::Degraded(cause) => self.record_startup_issue(HealthIssue {
                    component,
                    severity: HealthSeverity::Warning,
                    cause,
                    retry_after: None,
                }),
            }
        }
    }

    fn accumulate_stream_report_health(
        outcomes: &mut BTreeMap<String, CheckOutcome>,
        report: &StreamQueryReport,
    ) {
        for addon in &report.addon_outcomes {
            outcomes
                .entry(addon.component.clone())
                .or_insert(CheckOutcome::Skipped)
                .merge(addon.outcome.clone());
        }
        if report.debrid_outcome != CheckOutcome::Skipped {
            outcomes
                .entry("streams:debrid".to_owned())
                .or_insert(CheckOutcome::Skipped)
                .merge(report.debrid_outcome.clone());
        }
    }

    fn record_stream_query_health(&self, report: &StreamQueryReport) {
        let mut outcomes = BTreeMap::new();
        Self::accumulate_stream_report_health(&mut outcomes, report);
        self.apply_stream_health_outcomes(outcomes);
    }

    async fn first_episode_coords_for_title(
        &self,
        title_id: &str,
        season_filter: Option<u32>,
    ) -> (u32, u32) {
        let Ok(episodes) = self.store.list_episodes_for_title(title_id).await else {
            return (season_filter.unwrap_or(1), 1);
        };
        let picked = episodes
            .iter()
            .filter(|ep| match season_filter {
                Some(s) => ep.season_number == s,
                None => ep.season_number > 0,
            })
            .min_by_key(|ep| (ep.season_number, ep.episode_number));
        match picked {
            Some(ep) => (ep.season_number, ep.episode_number),
            None => (season_filter.unwrap_or(1), 1),
        }
    }

    async fn resolve_imdb_via_router(
        &self,
        ext_ids: &DomainExternalIds,
        kind: DomainMediaKind,
    ) -> Option<(DomainMediaKind, Option<String>)> {
        let router = self.metadata_router.as_ref()?;
        let fetched = if kind == DomainMediaKind::Anime {
            router
                .fetch_anime_resolved(ext_ids, None)
                .await
                .ok()
                .map(|r| r.title)
        } else {
            MetadataSource::fetch_title(router.as_ref(), ext_ids, kind)
                .await
                .ok()
        };
        if let Some(meta) = fetched {
            return Some((
                meta.kind,
                meta.external_ids
                    .imdb
                    .as_deref()
                    .and_then(normalize_imdb_id),
            ));
        }
        if kind == DomainMediaKind::Movie
            && ext_ids.tmdb.is_some()
            && let Ok(meta) =
                MetadataSource::fetch_title(router.as_ref(), ext_ids, DomainMediaKind::Series).await
        {
            return Some((
                meta.kind,
                meta.external_ids
                    .imdb
                    .as_deref()
                    .and_then(normalize_imdb_id),
            ));
        }
        None
    }

    async fn resolve_stream_target(
        &self,
        input: &StreamFindInput,
    ) -> Result<ResolvedStreamTarget, StreamFindFailure> {
        if let Some(title) = self.store.get_title(&input.title_id).await.ok().flatten() {
            let mut imdb_id = title
                .external_ids
                .imdb
                .as_deref()
                .and_then(normalize_imdb_id);
            if imdb_id.is_none()
                && let Some((_, resolved_imdb)) = self
                    .resolve_imdb_via_router(&title.external_ids, title.kind)
                    .await
            {
                imdb_id = resolved_imdb;
            }
            let (season, episode) = match title.kind {
                DomainMediaKind::Movie => (None, None),
                DomainMediaKind::Series | DomainMediaKind::Anime => {
                    match (input.season, input.episode) {
                        (Some(s), Some(e)) => (Some(s), Some(e)),
                        (Some(s), None) => {
                            let (rs, re) = self
                                .first_episode_coords_for_title(&title.id, Some(s))
                                .await;
                            (Some(rs), Some(re))
                        }
                        (None, Some(e)) => (Some(1), Some(e)),
                        (None, None) => {
                            let (rs, re) =
                                self.first_episode_coords_for_title(&title.id, None).await;
                            (Some(rs), Some(re))
                        }
                    }
                }
            };
            return Ok(ResolvedStreamTarget {
                title_id: title.id,
                kind: title.kind,
                imdb_id,
                season,
                episode,
            });
        }

        if let Some(imdb) = normalize_imdb_id(&input.title_id) {
            let is_series = input.season.is_some() || input.episode.is_some();
            let kind = if is_series {
                DomainMediaKind::Series
            } else {
                DomainMediaKind::Movie
            };
            let (season, episode) = if is_series {
                (
                    Some(input.season.unwrap_or(1)),
                    Some(input.episode.unwrap_or(1)),
                )
            } else {
                (None, None)
            };
            return Ok(ResolvedStreamTarget {
                title_id: input.title_id.clone(),
                kind,
                imdb_id: Some(imdb),
                season,
                episode,
            });
        }

        let hint = self.get_stream_target_hint(&input.title_id);
        if let Some(h) = &hint
            && h.imdb_id.is_some()
        {
            let (season, episode) = match h.kind {
                DomainMediaKind::Movie => (None, None),
                DomainMediaKind::Series | DomainMediaKind::Anime => (
                    Some(input.season.unwrap_or(1)),
                    Some(input.episode.unwrap_or(1)),
                ),
            };
            return Ok(ResolvedStreamTarget {
                title_id: input.title_id.clone(),
                kind: h.kind,
                imdb_id: h.imdb_id.clone(),
                season,
                episode,
            });
        }

        if let Some(ext_ids) = parse_external_ids_from_title_id(&input.title_id) {
            let inferred_kind = if let Some(h) = &hint {
                h.kind
            } else if ext_ids.anilist.is_some() || ext_ids.anidb.is_some() || ext_ids.mal.is_some()
            {
                DomainMediaKind::Anime
            } else if ext_ids.tvdb.is_some() || input.season.is_some() || input.episode.is_some() {
                DomainMediaKind::Series
            } else {
                DomainMediaKind::Movie
            };
            if let Some((resolved_kind, resolved_imdb)) =
                self.resolve_imdb_via_router(&ext_ids, inferred_kind).await
            {
                if resolved_imdb.is_some() {
                    self.record_stream_target_hint(
                        &input.title_id,
                        resolved_kind,
                        resolved_imdb.as_deref(),
                    );
                }
                let (season, episode) = match resolved_kind {
                    DomainMediaKind::Movie => (None, None),
                    DomainMediaKind::Series | DomainMediaKind::Anime => (
                        Some(input.season.unwrap_or(1)),
                        Some(input.episode.unwrap_or(1)),
                    ),
                };
                return Ok(ResolvedStreamTarget {
                    title_id: input.title_id.clone(),
                    kind: resolved_kind,
                    imdb_id: resolved_imdb,
                    season,
                    episode,
                });
            }
        }

        if let Some(h) = hint {
            let (season, episode) = match h.kind {
                DomainMediaKind::Movie => (None, None),
                DomainMediaKind::Series | DomainMediaKind::Anime => (
                    Some(input.season.unwrap_or(1)),
                    Some(input.episode.unwrap_or(1)),
                ),
            };
            return Ok(ResolvedStreamTarget {
                title_id: input.title_id.clone(),
                kind: h.kind,
                imdb_id: None,
                season,
                episode,
            });
        }

        Err(StreamFindFailure::TitleNotFound {
            title_id: input.title_id.clone(),
        })
    }

    pub async fn title_find(
        &self,
        input: TitleFindInput,
    ) -> Result<TitleFindOutput, TitleFindFailure> {
        let limit = input.limit.unwrap_or(20) as usize;
        let store_hits = self
            .store
            .search_titles(&input.query, limit.saturating_mul(2).max(20))
            .await
            .map_err(|err| TitleFindFailure::MetadataUnavailable {
                message: format!("store title search failed: {err}"),
            })?;

        let mut items = Vec::new();
        let mut library_titles = Vec::new();

        for hit in store_hits {
            let kind = from_domain_kind(hit.title.kind);
            if input.kind.is_some_and(|k| k != kind) {
                continue;
            }
            if input.year.is_some_and(|y| hit.title.year != Some(y)) {
                continue;
            }
            items.push(TitleMatch {
                title_id: hit.title.id.clone(),
                kind,
                name: hit.title.name.clone(),
                year: hit.title.year,
                external_ids: from_domain_external_ids(&hit.title.external_ids),
                in_library: true,
                monitored: hit.title.monitored,
                streamable: false,
            });
            library_titles.push(hit.title);
            if items.len() >= limit {
                break;
            }
        }

        if let Some(router) = &self.metadata_router
            && (items.len() < limit || items.iter().any(|item| item.external_ids.imdb.is_none()))
        {
            let query = MetadataQuery {
                text: input.query.clone(),
                kind: input.kind.map(to_domain_kind),
                year: input.year,
            };
            match router.search(&query).await {
                Ok(matches) => {
                    for m in matches {
                        if input.year.is_some_and(|y| m.year != Some(y)) {
                            continue;
                        }
                        if let Some(lib_idx) = library_titles.iter().position(|t| {
                            external_ids_overlap(&t.external_ids, &m.external_ids)
                                || (t.kind == m.kind
                                    && t.name.eq_ignore_ascii_case(&m.name)
                                    && t.year == m.year)
                        }) {
                            if let Some(existing) = items.get_mut(lib_idx)
                                && existing.external_ids.imdb.is_none()
                                && m.external_ids.imdb.is_some()
                            {
                                existing.external_ids.imdb = m.external_ids.imdb.clone();
                            }
                            continue;
                        }
                        if items.len() >= limit {
                            continue;
                        }
                        let ext_id =
                            external_match_title_id(m.kind, &m.name, m.year, &m.external_ids);
                        self.record_stream_target_hint(
                            &ext_id,
                            m.kind,
                            m.external_ids.imdb.as_deref(),
                        );
                        items.push(TitleMatch {
                            title_id: ext_id,
                            kind: from_domain_kind(m.kind),
                            name: m.name,
                            year: m.year,
                            external_ids: from_domain_external_ids(&m.external_ids),
                            in_library: false,
                            monitored: false,
                            streamable: false,
                        });
                    }
                }
                Err(err) if items.is_empty() => {
                    return Err(TitleFindFailure::MetadataUnavailable {
                        message: err.to_string(),
                    });
                }
                Err(_) => {}
            }
        }

        struct StreamProbeRequest {
            item_idx: usize,
            title_id: String,
            kind: DomainMediaKind,
            imdb_id: Option<String>,
            external_ids: DomainExternalIds,
            season: Option<u32>,
            episode: Option<u32>,
        }

        let has_addons = self.stream_resolver.as_ref().is_some_and(|r| !r.is_empty());
        let mut uncached_probes: Vec<StreamProbeRequest> = Vec::new();
        for (idx, item) in items.iter_mut().enumerate() {
            let domain_kind = to_domain_kind(item.kind);
            let imdb = item
                .external_ids
                .imdb
                .as_deref()
                .and_then(normalize_imdb_id);
            let (probe_season, probe_episode) = match domain_kind {
                DomainMediaKind::Movie => (None, None),
                DomainMediaKind::Series | DomainMediaKind::Anime => {
                    if item.in_library {
                        let (s, e) = self
                            .first_episode_coords_for_title(&item.title_id, None)
                            .await;
                        (Some(s), Some(e))
                    } else {
                        (Some(1), Some(1))
                    }
                }
            };

            let cached = match self
                .lookup_cached_streams(&item.title_id, imdb.as_deref(), None, None)
                .await
            {
                Some(streams) => Some(streams),
                None if probe_season.is_some() => {
                    self.lookup_cached_streams(
                        &item.title_id,
                        imdb.as_deref(),
                        probe_season,
                        probe_episode,
                    )
                    .await
                }
                None => None,
            };

            if let Some(streams) = cached {
                item.streamable = streams
                    .iter()
                    .any(|s| s.cached && is_http_playback_url(&s.url));
            } else if has_addons {
                let dom_ext = DomainExternalIds {
                    tmdb: item.external_ids.tmdb,
                    imdb: imdb.clone(),
                    tvdb: item.external_ids.tvdb,
                    anidb: item.external_ids.anidb,
                    anilist: item.external_ids.anilist,
                    mal: item.external_ids.mal,
                    jellyfin: item.external_ids.jellyfin.clone(),
                };
                let can_resolve_imdb = self.metadata_router.is_some()
                    && (dom_ext.tmdb.is_some()
                        || dom_ext.tvdb.is_some()
                        || dom_ext.anilist.is_some()
                        || dom_ext.anidb.is_some()
                        || dom_ext.mal.is_some());
                if imdb.is_some() || can_resolve_imdb {
                    uncached_probes.push(StreamProbeRequest {
                        item_idx: idx,
                        title_id: item.title_id.clone(),
                        kind: domain_kind,
                        imdb_id: imdb,
                        external_ids: dom_ext,
                        season: probe_season,
                        episode: probe_episode,
                    });
                }
            }
        }

        if !uncached_probes.is_empty()
            && let Some(resolver) = self.stream_resolver.clone()
        {
            let rd = self.real_debrid_client().cloned();
            let ttl = resolver.cache_ttl();
            let deadline = tokio::time::Instant::now()
                + resolver.request_timeout()
                + Duration::from_millis(250);
            let live_health: Arc<std::sync::Mutex<BTreeMap<String, CheckOutcome>>> =
                Arc::new(std::sync::Mutex::new(BTreeMap::new()));
            let mut in_flight = FuturesUnordered::new();

            for probe in uncached_probes {
                let ctx = self.clone();
                let resolver = Arc::clone(&resolver);
                let rd = rd.clone();
                let health_sink = Arc::clone(&live_health);
                in_flight.push(async move {
                    let resolved_imdb = match probe.imdb_id {
                        Some(imdb) => Some(imdb),
                        None => ctx
                            .resolve_imdb_via_router(&probe.external_ids, probe.kind)
                            .await
                            .and_then(|(_, imdb)| imdb),
                    };
                    let Some(imdb_id) = resolved_imdb else {
                        return (probe.item_idx, None, None);
                    };
                    let cache_key =
                        stream_cache_key(&format!("imdb:{imdb_id}"), probe.season, probe.episode);
                    if let Some(streams) = ctx
                        .lookup_cached_streams(
                            &probe.title_id,
                            Some(&imdb_id),
                            probe.season,
                            probe.episode,
                        )
                        .await
                    {
                        let streamable = streams
                            .iter()
                            .any(|st| st.cached && is_http_playback_url(&st.url));
                        return (probe.item_idx, Some(imdb_id), Some(streamable));
                    }
                    let key_lock = ctx.stream_cache_lock(&cache_key).await;
                    let _guard = key_lock.lock().await;
                    if let Some(streams) = ctx
                        .lookup_cached_streams(
                            &probe.title_id,
                            Some(&imdb_id),
                            probe.season,
                            probe.episode,
                        )
                        .await
                    {
                        let streamable = streams
                            .iter()
                            .any(|st| st.cached && is_http_playback_url(&st.url));
                        return (probe.item_idx, Some(imdb_id), Some(streamable));
                    }
                    let report = resolver
                        .query_streams_with_sink(
                            probe.kind,
                            &imdb_id,
                            probe.season,
                            probe.episode,
                            rd.as_deref(),
                            Some(health_sink),
                        )
                        .await;
                    let has_playable = report
                        .streams
                        .iter()
                        .any(|st| st.cached && is_http_playback_url(&st.url));
                    if report.is_complete() {
                        ctx.put_cached_streams(&cache_key, &report.streams, ttl)
                            .await;
                    }
                    let streamable = if report.succeeded_addons > 0
                        && !(report.debrid_outcome.is_degraded() && !has_playable)
                    {
                        Some(has_playable)
                    } else {
                        None
                    };
                    (probe.item_idx, Some(imdb_id), streamable)
                });
            }

            let mut timed_out_probes = 0usize;
            while !in_flight.is_empty() {
                match tokio::time::timeout_at(deadline, in_flight.next()).await {
                    Ok(Some((item_idx, resolved_imdb, streamable))) => {
                        if let Some(item) = items.get_mut(item_idx) {
                            if let Some(imdb_id) = resolved_imdb {
                                if item.external_ids.imdb.is_none() {
                                    item.external_ids.imdb = Some(imdb_id.clone());
                                }
                                if !item.in_library {
                                    self.record_stream_target_hint(
                                        &item.title_id,
                                        to_domain_kind(item.kind),
                                        Some(&imdb_id),
                                    );
                                }
                            }
                            if let Some(is_streamable) = streamable {
                                item.streamable = is_streamable;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(_) => {
                        timed_out_probes = in_flight.len();
                        break;
                    }
                }
            }
            let mut aggregated_health = live_health
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            if timed_out_probes > 0 {
                aggregated_health.insert(
                    "streams:probe".to_owned(),
                    CheckOutcome::Degraded(format!(
                        "{timed_out_probes} stream availability probe(s) exceeded title.find timeout budget"
                    )),
                );
            } else {
                aggregated_health.insert("streams:probe".to_owned(), CheckOutcome::Healthy);
            }
            self.apply_stream_health_outcomes(aggregated_health);
        }

        Ok(TitleFindOutput { items })
    }

    pub async fn title_get(&self, input: TitleGetInput) -> Result<TitleGetOutput, TitleGetFailure> {
        let Some(title) = self.store.get_title(&input.title_id).await.ok().flatten() else {
            return Err(TitleGetFailure::TitleNotFound {
                title_id: input.title_id,
            });
        };

        let seasons = self
            .store
            .list_seasons_for_title(&title.id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|s| SeasonSummary {
                season_number: s.season_number,
                monitored: s.monitored,
            })
            .collect();

        let domain_episodes = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let aired_episode_count =
            effective_aired_episode_count(&title, &domain_episodes, Utc::now().date_naive());
        let episodes = domain_episodes.iter().map(from_domain_episode).collect();

        let file_records = self
            .store
            .list_media_files_for_title(&title.id)
            .await
            .unwrap_or_default();

        let mut subtitles = Vec::new();
        let mut files = Vec::with_capacity(file_records.len());
        for rec in file_records {
            let subs = self
                .store
                .list_subtitles_for_media_file(&rec.file.id)
                .await
                .unwrap_or_default();
            subtitles.extend(subs.iter().map(from_domain_subtitle));
            files.push(from_domain_media_file(&rec.file, title.id.clone()));
        }

        let mut history: Vec<HistoryEntry> = self
            .store
            .list_history_for_title(&title.id, 50)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|h| HistoryEntry {
                event: h.event_type,
                timestamp: h.occurred_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                summary: h
                    .source_title
                    .unwrap_or_else(|| format!("{} ({})", h.source_app, h.source_id)),
            })
            .collect();

        if let Ok(prov) = self
            .store
            .grab_provenance(&MediaTarget::Title {
                id: title.id.clone(),
            })
            .await
        {
            for cand in prov.candidates {
                if cand.grabbed {
                    let dl_id = cand.download_id.as_deref().unwrap_or("unknown");
                    history.push(HistoryEntry {
                        event: "release.grabbed".to_owned(),
                        timestamp: title.added_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                        summary: format!(
                            "{} (score {}, download {dl_id})",
                            cand.release_title, cand.score
                        ),
                    });
                }
            }
        }

        Ok(TitleGetOutput {
            title_id: title.id,
            kind: from_domain_kind(title.kind),
            name: title.name,
            year: title.year,
            external_ids: from_domain_external_ids(&title.external_ids),
            monitored: title.monitored,
            profile_id: title.profile_id,
            aired_episode_count,
            seasons,
            episodes,
            files,
            subtitles,
            history,
        })
    }

    pub async fn library_add(
        &self,
        input: LibraryAddInput,
    ) -> Result<LibraryAddOutput, LibraryAddFailure> {
        if self
            .store
            .get_title(&input.title_id)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return Err(LibraryAddFailure::AlreadyInLibrary {
                title_id: input.title_id,
            });
        }

        let profile_id = match input.profile_id {
            Some(pid) => {
                if self.store.get_profile(&pid).await.ok().flatten().is_none() {
                    return Err(LibraryAddFailure::ProfileNotFound { profile_id: pid });
                }
                pid
            }
            None => {
                let default_id = "default-1080p".to_owned();
                if self
                    .store
                    .get_profile(&default_id)
                    .await
                    .ok()
                    .flatten()
                    .is_none()
                {
                    let _ = self.store.upsert_profile(&default_profile_record()).await;
                }
                default_id
            }
        };

        let monitored = input.monitored.unwrap_or(true);
        let domain_kind = to_domain_kind(input.kind);
        let enriched = match &self.metadata_router {
            Some(router) => enrich_from_metadata_router(router, &input.title_id, domain_kind).await,
            None => None,
        };

        let external_ids = enriched
            .as_ref()
            .map(|m| m.external_ids.clone())
            .or_else(|| parse_external_ids_from_title_id(&input.title_id))
            .unwrap_or_default();
        let aliases = enriched
            .as_ref()
            .map(|m| m.aliases.clone())
            .unwrap_or_default();
        let aired_episode_count = enriched.as_ref().and_then(|m| m.aired_episode_count);

        let title = Title {
            id: input.title_id.clone(),
            kind: domain_kind,
            name: input.name.clone(),
            sort_name: input.name.to_lowercase(),
            year: input
                .year
                .or_else(|| enriched.as_ref().and_then(|m| m.year)),
            aliases,
            external_ids,
            monitored,
            profile_id: Some(profile_id.clone()),
            root_path: self
                .import_roots
                .as_ref()
                .and_then(|r| r.library_roots.first())
                .map(|p| p.to_string_lossy().into_owned()),
            aired_episode_count,
            added_at: Utc::now(),
        };

        let mut season_numbers: BTreeSet<u32> =
            input.seasons.unwrap_or_default().into_iter().collect();
        if let Some(meta) = &enriched {
            for ep in &meta.episodes {
                season_numbers.insert(ep.season_number);
            }
        }
        if season_numbers.is_empty() && matches!(input.kind, MediaKind::Series | MediaKind::Anime) {
            season_numbers.insert(1);
        }

        let seasons: Vec<Season> = season_numbers
            .iter()
            .map(|season_number| Season {
                id: format!("{}-s{season_number:02}", title.id),
                title_id: title.id.clone(),
                season_number: *season_number,
                monitored,
            })
            .collect();

        let episodes: Vec<(String, Episode)> = enriched
            .map(|meta| {
                meta.episodes
                    .into_iter()
                    .map(|ep| {
                        let season_id = format!("{}-s{:02}", title.id, ep.season_number);
                        let episode = Episode {
                            id: format!(
                                "{}-s{:02}e{:02}",
                                title.id, ep.season_number, ep.episode_number
                            ),
                            title_id: title.id.clone(),
                            season_number: ep.season_number,
                            episode_number: ep.episode_number,
                            absolute_number: ep.absolute_number,
                            name: ep.name,
                            air_date: ep.air_date,
                            monitored,
                            canon_status: ep.canon_status,
                        };
                        (season_id, episode)
                    })
                    .collect()
            })
            .unwrap_or_default();

        match self
            .store
            .create_title_graph_atomic(&title, &seasons, &episodes)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return Err(LibraryAddFailure::AlreadyInLibrary {
                    title_id: input.title_id,
                });
            }
            Err(_) => {
                return Err(LibraryAddFailure::TitleNotFound {
                    title_id: input.title_id,
                });
            }
        }

        let _ = self
            .store
            .upsert_history_entry(&HistoryEntryRecord {
                id: format!("rustarrr:add:{}", title.id),
                source_app: "rustarrr".to_owned(),
                source_id: format!("add:{}", title.id),
                event_type: "library.added".to_owned(),
                title_id: Some(title.id.clone()),
                episode_id: None,
                source_title: Some(format!("Added {}", title.name)),
                quality: None,
                languages: Vec::new(),
                custom_format_score: None,
                download_id: None,
                occurred_at: title.added_at,
                payload: json!({ "title_id": title.id, "profile_id": profile_id }),
            })
            .await;

        let search_queued = if input.search_now.unwrap_or(false) {
            let has_indexers = !self.indexers.read().await.manager.is_empty();
            if has_indexers {
                self.download_releases(DownloadReleasesInput {
                    title_id: title.id.clone(),
                    season: None,
                    episode: None,
                    include_rejected: Some(true),
                })
                .await
                .is_ok()
            } else {
                false
            }
        } else {
            false
        };

        Ok(LibraryAddOutput {
            title_id: title.id,
            monitored,
            profile_id,
            search_queued,
        })
    }

    pub async fn library_list(
        &self,
        input: LibraryListInput,
    ) -> Result<LibraryListOutput, LibraryListFailure> {
        let mut titles =
            self.store
                .list_titles()
                .await
                .map_err(|err| LibraryListFailure::StoreUnavailable {
                    message: err.to_string(),
                })?;
        titles.sort_by(|a, b| a.id.cmp(&b.id));

        let files = self.store.list_all_media_files().await.map_err(|err| {
            LibraryListFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        let mut file_counts: HashMap<String, u32> = HashMap::new();
        for mf in files {
            if let Some(tid) = mf.title_id {
                *file_counts.entry(tid).or_insert(0) += 1;
            }
        }

        let limit = input.limit.unwrap_or(50) as usize;
        let filtered: Vec<LibraryItemSummary> = titles
            .into_iter()
            .filter(|title| {
                let kind = from_domain_kind(title.kind);
                input.kind.is_none_or(|k| k == kind)
                    && input.monitored.is_none_or(|m| m == title.monitored)
                    && input
                        .cursor
                        .as_deref()
                        .is_none_or(|cursor| title.id.as_str() > cursor)
            })
            .map(|title| LibraryItemSummary {
                file_count: file_counts.get(&title.id).copied().unwrap_or(0),
                title_id: title.id,
                kind: from_domain_kind(title.kind),
                name: title.name,
                year: title.year,
                monitored: title.monitored,
                profile_id: title
                    .profile_id
                    .unwrap_or_else(|| "default-1080p".to_owned()),
            })
            .collect();

        let has_more = filtered.len() > limit;
        let items: Vec<LibraryItemSummary> = filtered.into_iter().take(limit).collect();
        let next_cursor = has_more
            .then(|| items.last().map(|item| item.title_id.clone()))
            .flatten();

        Ok(LibraryListOutput { items, next_cursor })
    }

    pub async fn library_status(
        &self,
        input: LibraryStatusInput,
    ) -> Result<LibraryStatusOutput, LibraryStatusFailure> {
        if let Some(title_id) = input.title_id.as_ref()
            && self
                .store
                .get_title(title_id)
                .await
                .ok()
                .flatten()
                .is_none()
        {
            return Err(LibraryStatusFailure::TitleNotFound {
                title_id: title_id.clone(),
            });
        }

        let media_files = match input.title_id.as_deref() {
            Some(tid) => self
                .store
                .list_media_files_for_title(tid)
                .await
                .unwrap_or_default(),
            None => self.store.list_all_media_files().await.unwrap_or_default(),
        };

        let aired_missing = self
            .store
            .missing_subtitles_for_aired_episodes(
                Utc::now().date_naive(),
                input.title_id.as_deref(),
            )
            .await
            .unwrap_or_default();
        let aired_missing_by_file: HashMap<String, Vec<String>> = aired_missing
            .into_iter()
            .map(|m| {
                let mut langs = m.missing_languages;
                langs.extend(m.unverified_languages);
                langs.sort();
                langs.dedup();
                (m.media_file_id, langs)
            })
            .collect();

        let mut items = Vec::with_capacity(media_files.len());
        for rec in media_files {
            let title_id = rec.title_id.clone().unwrap_or_default();
            let subs = self
                .store
                .list_subtitles_for_media_file(&rec.file.id)
                .await
                .unwrap_or_default();
            let required = if !rec.required_subtitle_languages.is_empty() {
                rec.required_subtitle_languages.clone()
            } else {
                self.required_languages_for_title(&title_id).await
            };

            let mut missing_languages: Vec<String> = required
                .iter()
                .filter(|lang| !subs.iter().any(|s| &s.language == *lang && s.verified))
                .cloned()
                .collect();
            if let Some(aired_langs) = aired_missing_by_file.get(&rec.file.id) {
                for lang in aired_langs {
                    if !missing_languages.contains(lang) {
                        missing_languages.push(lang.clone());
                    }
                }
            }

            let ready = missing_languages.is_empty();
            let summary = from_domain_media_file(&rec.file, title_id.clone());
            items.push(FileReadinessStatus {
                title_id,
                media_file_id: rec.file.id,
                path: rec.file.path,
                ready,
                audio_languages: summary.audio_languages,
                subtitles: subs.iter().map(from_domain_subtitle).collect(),
                missing_languages,
            });
        }

        Ok(LibraryStatusOutput { items })
    }

    pub(crate) async fn required_languages_for_title(&self, title_id: &str) -> Vec<String> {
        let Ok(Some(title)) = self.store.get_title(title_id).await else {
            return Vec::new();
        };
        let Some(profile_id) = title.profile_id.as_deref() else {
            return Vec::new();
        };
        self.store
            .get_profile(profile_id)
            .await
            .ok()
            .flatten()
            .map(|p| p.required_subtitle_languages)
            .unwrap_or_default()
    }

    pub async fn library_remove(
        &self,
        input: LibraryRemoveInput,
    ) -> Result<LibraryRemoveOutput, LibraryRemoveFailure> {
        if self
            .store
            .get_title(&input.title_id)
            .await
            .ok()
            .flatten()
            .is_none()
        {
            return Err(LibraryRemoveFailure::TitleNotFound {
                title_id: input.title_id,
            });
        }

        let delete_files = input.delete_files.unwrap_or(false);
        let cancel_downloads = input.cancel_downloads.unwrap_or(true);
        let scope = DeleteScope::Title {
            id: input.title_id.clone(),
        };

        let targets = self.store.delete_targets(&scope).await.map_err(|err| {
            LibraryRemoveFailure::CleanupFailed {
                stage: "database".to_owned(),
                message: err.to_string(),
            }
        })?;

        let mut cancelled_downloads = 0u32;
        if cancel_downloads {
            for dl_id in &targets.active_download_ids {
                if let Some(orch) = &self.download_orchestrator
                    && let Some(snap) = orch.get_snapshot(dl_id).await
                {
                    if matches!(
                        snap.state,
                        OrchestratorState::Failed
                            | OrchestratorState::Cancelled
                            | OrchestratorState::Imported
                    ) {
                        continue;
                    }
                    orch.cancel_download(dl_id, delete_files, Some("Title removed".to_owned()))
                        .await
                        .map_err(|err| LibraryRemoveFailure::CleanupFailed {
                            stage: "download".to_owned(),
                            message: format!("{dl_id}: {err}"),
                        })?;
                    cancelled_downloads += 1;
                    continue;
                }
                if let Some(cp) =
                    self.store
                        .get_download_checkpoint(dl_id)
                        .await
                        .map_err(|err| LibraryRemoveFailure::CleanupFailed {
                            stage: "download".to_owned(),
                            message: err.to_string(),
                        })?
                {
                    if cp.item.state == rustarrr_domain::DownloadState::Failed || cp.imported {
                        continue;
                    }
                    if let Some(client) = self.download_clients.get(&cp.item.protocol) {
                        let ext_id = cp.external_id.as_deref().unwrap_or(dl_id.as_str());
                        match client.cancel(ext_id, delete_files).await {
                            Ok(()) => {
                                cancelled_downloads += 1;
                            }
                            Err(ExtensionError::NotFound { .. }) => {}
                            Err(err) => {
                                return Err(LibraryRemoveFailure::CleanupFailed {
                                    stage: "download".to_owned(),
                                    message: format!("{dl_id}: {err}"),
                                });
                            }
                        }
                    } else if cp.external_id.is_some() {
                        return Err(LibraryRemoveFailure::CleanupFailed {
                            stage: "download".to_owned(),
                            message: format!(
                                "{dl_id}: no download client registered for protocol {:?}",
                                cp.item.protocol
                            ),
                        });
                    }
                }
            }
        }

        let handled: Arc<dyn DownloadClient> = Arc::new(AlreadyHandledDownloads);
        let mut downloads_map = HashMap::new();
        for proto in [
            DomainProtocol::RealDebrid,
            DomainProtocol::BitTorrent,
            DomainProtocol::QBittorrent,
        ] {
            downloads_map.insert(proto, Arc::clone(&handled));
        }

        let roots = self.import_roots.clone().unwrap_or_default();
        let deleter = LibraryDeleter::new(
            (*self.store).clone(),
            roots,
            downloads_map,
            self.media_server.clone(),
        );

        let report = deleter
            .remove(&scope, delete_files)
            .await
            .map_err(|err| match err {
                MediaImportError::PartialDelete { report } => {
                    let first = report.failures.first();
                    let stage = first
                        .map(|f| format!("{:?}", f.place).to_lowercase())
                        .unwrap_or_else(|| "delete".to_owned());
                    let message = first
                        .map(|f| format!("{}: {}", f.target, f.message))
                        .unwrap_or_else(|| "partial delete failure".to_owned());
                    LibraryRemoveFailure::CleanupFailed { stage, message }
                }
                MediaImportError::Store(StoreError::NotFound { table: "title", id }) => {
                    LibraryRemoveFailure::TitleNotFound { title_id: id }
                }
                other => LibraryRemoveFailure::CleanupFailed {
                    stage: "delete".to_owned(),
                    message: other.to_string(),
                },
            })?;

        if let Some(orch) = &self.download_orchestrator {
            for dl_id in &targets.active_download_ids {
                orch.forget_download(dl_id).await;
            }
        }

        Ok(LibraryRemoveOutput {
            title_id: input.title_id,
            removed_from_db: report.db_deleted,
            deleted_files: report.deleted_files.len() as u32,
            removed_from_jellyfin: !report.deleted_jellyfin_items.is_empty()
                || !report.notified_jellyfin_paths.is_empty(),
            cancelled_downloads,
        })
    }

    pub(crate) async fn resolve_anime_mapping(
        &self,
        title: &Title,
        episodes: &[Episode],
    ) -> (Option<AnimeEpisodeMap>, rustarrr_domain::ExternalIds) {
        if title.kind != DomainMediaKind::Anime {
            return (None, title.external_ids.clone());
        }
        if let Some(router) = &self.metadata_router
            && let Ok(resolved) = router.fetch_anime_resolved(&title.external_ids, None).await
        {
            return (Some(resolved.episode_map), resolved.title.external_ids);
        }
        let ep_metas: Vec<rustarrr_domain::EpisodeMetadata> = episodes
            .iter()
            .map(|e| rustarrr_domain::EpisodeMetadata {
                season_number: e.season_number,
                episode_number: e.episode_number,
                absolute_number: e.absolute_number,
                name: e.name.clone(),
                air_date: e.air_date,
                canon_status: e.canon_status,
            })
            .collect();
        if ep_metas.is_empty() {
            (None, title.external_ids.clone())
        } else {
            (
                Some(AnimeEpisodeMap::build(&ep_metas, None, &[], None)),
                title.external_ids.clone(),
            )
        }
    }

    pub(crate) fn jellyfin_provider_id_for(
        &self,
        kind: DomainMediaKind,
        external_ids: &rustarrr_domain::ExternalIds,
    ) -> Option<JellyfinProviderId> {
        if !self.jellyfin_provider_id_tags {
            return None;
        }
        JellyfinProviderId::from_external_ids(kind, external_ids)
    }

    async fn ensure_episode_record(
        &self,
        title: &Title,
        existing_eps: &mut Vec<Episode>,
        season_num: u32,
        ep_num: u32,
        absolute_number: Option<u32>,
    ) -> Result<String, MediaImportError> {
        if let Some(existing) = existing_eps
            .iter()
            .find(|e| e.season_number == season_num && e.episode_number == ep_num)
        {
            return Ok(existing.id.clone());
        }
        let season_id = format!("{}-s{season_num:02}", title.id);
        let new_ep_id = format!("{}-s{season_num:02}e{ep_num:02}", title.id);
        self.store
            .upsert_season(&Season {
                id: season_id.clone(),
                title_id: title.id.clone(),
                season_number: season_num,
                monitored: title.monitored,
            })
            .await?;
        let ep = Episode {
            id: new_ep_id.clone(),
            title_id: title.id.clone(),
            season_number: season_num,
            episode_number: ep_num,
            absolute_number: absolute_number
                .or_else(|| (title.kind == DomainMediaKind::Anime).then_some(ep_num)),
            name: None,
            air_date: None,
            monitored: title.monitored,
            canon_status: DomainCanonStatus::Unknown,
        };
        self.store.upsert_episode(&season_id, &ep).await?;
        existing_eps.push(ep);
        Ok(new_ep_id)
    }

    pub(crate) async fn import_single_file_for_title(
        &self,
        params: SingleFileImportParams<'_>,
    ) -> Result<ImportOutcome, MediaImportError> {
        let SingleFileImportParams {
            title,
            source_path,
            target,
            naming,
            download_id,
            mode,
            external_ids,
        } = params;
        let Some(roots) = self.import_roots.clone() else {
            return Err(MediaImportError::InvalidInput(
                "Import roots are not configured (set RUSTARRR_LIBRARY_ROOT and RUSTARRR_DOWNLOAD_ROOT).".to_owned(),
            ));
        };
        let Some(library_root) = roots.library_roots.first().cloned() else {
            return Err(MediaImportError::InvalidInput(
                "No library root configured for import.".to_owned(),
            ));
        };

        let required_subtitle_languages = self.required_languages_for_title(&title.id).await;
        let media_file_id = self.alloc_id("file");
        let job_id = self.alloc_id("imp");
        let provider_id = self.jellyfin_provider_id_for(title.kind, external_ids);
        let imported_source_title = source_path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| source_path.to_string_lossy().into_owned());
        let imported_episode_id = match &target {
            MediaTarget::Episode { id } => Some(id.clone()),
            MediaTarget::Title { .. } => None,
        };

        let mut runner = ImportRunner::new((*self.store).clone(), roots);
        if let Some(jf) = &self.media_server {
            runner =
                runner.with_media_server(Arc::clone(jf) as Arc<dyn rustarrr_domain::MediaServer>);
        }

        let outcome = runner
            .import_file_with_provider_id(
                ImportRequest {
                    job_id,
                    target,
                    download_id: download_id.clone(),
                    media_file_id,
                    source_path: source_path.clone(),
                    library_root,
                    naming,
                    mode,
                    replace_existing: true,
                    required_subtitle_languages,
                },
                provider_id.as_ref(),
            )
            .await?;

        self.bus.observe_committed_seq(outcome.event.seq);
        let _ = self
            .store
            .upsert_history_entry(&HistoryEntryRecord {
                id: format!("rustarrr:import:{}", outcome.media_file.id),
                source_app: "rustarrr".to_owned(),
                source_id: format!("import:{}", outcome.media_file.id),
                event_type: "library.imported".to_owned(),
                title_id: Some(title.id.clone()),
                episode_id: imported_episode_id,
                source_title: Some(imported_source_title),
                quality: None,
                languages: Vec::new(),
                custom_format_score: None,
                download_id,
                occurred_at: outcome.media_file.imported_at,
                payload: json!({
                    "media_file_id": outcome.media_file.id,
                    "path": outcome.media_file.path,
                    "source_path": source_path.to_string_lossy(),
                }),
            })
            .await;

        Ok(outcome)
    }

    pub(crate) async fn import_pack_for_title(
        &self,
        title: &Title,
        source_dir: &Path,
        download_id: Option<String>,
        mode: ImportMode,
    ) -> Result<(PackImportOutcome, Vec<(Option<u32>, Option<u32>)>), MediaImportError> {
        let Some(roots) = self.import_roots.clone() else {
            return Err(MediaImportError::InvalidInput(
                "Import roots are not configured (set RUSTARRR_LIBRARY_ROOT and RUSTARRR_DOWNLOAD_ROOT).".to_owned(),
            ));
        };
        let Some(library_root) = roots.library_roots.first().cloned() else {
            return Err(MediaImportError::InvalidInput(
                "No library root configured for import.".to_owned(),
            ));
        };

        let canonical_dir = ensure_contained_in_any_root(&roots.download_roots, source_dir)?;
        let candidates = discover_importable_media_files(&canonical_dir)?;
        if candidates.is_empty() {
            return Err(MediaImportError::InvalidInput(format!(
                "No non-empty playable media files found in directory '{}'.",
                source_dir.display()
            )));
        }

        let mut existing_eps = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let (anime_map, enriched_ids) = self.resolve_anime_mapping(title, &existing_eps).await;
        let provider_id = self.jellyfin_provider_id_for(title.kind, &enriched_ids);
        let required_subtitle_languages = self.required_languages_for_title(&title.id).await;

        struct PlannedPackItem {
            path: PathBuf,
            season_num: u32,
            ep_nums: Vec<u32>,
            first_ep: u32,
            abs_num: Option<u32>,
        }

        let mut planned = Vec::new();
        let mut claimed_targets: BTreeSet<(u32, u32)> = BTreeSet::new();
        let mut unresolved_files: Vec<String> = Vec::new();
        let mut duplicate_targets: Vec<String> = Vec::new();

        for path in candidates {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let parsed = parse_release(name, title.kind);

            let resolved_se: Option<(u32, Vec<u32>, Option<u32>)> =
                if let Some(ref map) = anime_map {
                    let res = map.resolve_release(&parsed);
                    if !res.episodes.is_empty() {
                        let season = res.episodes[0].tvdb_season;
                        let same_season: Vec<u32> = res
                            .episodes
                            .iter()
                            .filter(|e| e.tvdb_season == season)
                            .map(|e| e.tvdb_episode)
                            .collect();
                        let first_abs = res.episodes[0].tvdb_absolute;
                        (!same_season.is_empty()).then_some((season, same_season, first_abs))
                    } else {
                        None
                    }
                } else {
                    None
                }
                .or_else(|| {
                    if let Some(season) = parsed.season
                        && !parsed.episodes.is_empty()
                    {
                        return Some((season, parsed.episodes.clone(), None));
                    }
                    if !parsed.absolute_episodes.is_empty() {
                        let mut matched_by_abs: Vec<(u32, u32, u32)> = Vec::new();
                        for &abs in &parsed.absolute_episodes {
                            if let Some(ep) =
                                existing_eps.iter().find(|e| e.absolute_number == Some(abs))
                            {
                                matched_by_abs.push((ep.season_number, ep.episode_number, abs));
                            }
                        }
                        if let Some(&(season, _, first_abs)) = matched_by_abs.first() {
                            let eps: Vec<u32> = matched_by_abs
                                .iter()
                                .filter(|(s, _, _)| *s == season)
                                .map(|(_, e, _)| *e)
                                .collect();
                            return Some((season, eps, Some(first_abs)));
                        }
                        let fallback_season = parsed.season.unwrap_or(1);
                        return Some((
                            fallback_season,
                            parsed.absolute_episodes.clone(),
                            parsed.absolute_episodes.first().copied(),
                        ));
                    }
                    None
                });

            let Some((season_num, ep_nums, abs_num)) = resolved_se else {
                unresolved_files.push(name.to_owned());
                continue;
            };
            let Some(&first_ep) = ep_nums.first() else {
                unresolved_files.push(name.to_owned());
                continue;
            };
            let mut conflicting = Vec::new();
            for &ep_num in &ep_nums {
                if !claimed_targets.insert((season_num, ep_num)) {
                    conflicting.push(format!("S{season_num:02}E{ep_num:02}"));
                }
            }
            if !conflicting.is_empty() {
                duplicate_targets.push(format!("{name} -> {}", conflicting.join(", ")));
                continue;
            }

            planned.push(PlannedPackItem {
                path,
                season_num,
                ep_nums,
                first_ep,
                abs_num,
            });
        }

        if !unresolved_files.is_empty() || !duplicate_targets.is_empty() {
            let mut details = Vec::new();
            if !unresolved_files.is_empty() {
                details.push(format!("unresolved files: {}", unresolved_files.join(", ")));
            }
            if !duplicate_targets.is_empty() {
                details.push(format!(
                    "duplicate episode targets: {}",
                    duplicate_targets.join(", ")
                ));
            }
            return Err(MediaImportError::InvalidInput(format!(
                "Pack directory '{}' for '{}' cannot be finalized ({})",
                source_dir.display(),
                title.name,
                details.join("; ")
            )));
        }

        let mut items = Vec::with_capacity(planned.len());
        let mut item_meta: Vec<PackItemMeta> = Vec::with_capacity(planned.len());
        for entry in planned {
            let episode_id = self
                .ensure_episode_record(
                    title,
                    &mut existing_eps,
                    entry.season_num,
                    entry.first_ep,
                    entry.abs_num,
                )
                .await?;
            let media_file_id = self.alloc_id("file");
            let job_id = self.alloc_id("imp");
            items.push(PackImportItem {
                job_id,
                target: MediaTarget::Episode {
                    id: episode_id.clone(),
                },
                media_file_id,
                source_path: entry.path.clone(),
                naming: MediaNaming::Episode {
                    show: title.name.clone(),
                    season: entry.season_num,
                    episodes: entry.ep_nums,
                },
                required_subtitle_languages: required_subtitle_languages.clone(),
            });
            item_meta.push(PackItemMeta {
                src_path: entry.path,
                episode_id: Some(episode_id),
                season: Some(entry.season_num),
                episode: Some(entry.first_ep),
            });
        }

        let mut runner = ImportRunner::new((*self.store).clone(), roots);
        if let Some(jf) = &self.media_server {
            runner =
                runner.with_media_server(Arc::clone(jf) as Arc<dyn rustarrr_domain::MediaServer>);
        }

        let outcome = runner
            .import_pack_directory(PackImportRequest {
                source_dir: canonical_dir,
                download_id: download_id.clone(),
                library_root,
                provider_id,
                mode,
                replace_existing: true,
                items,
            })
            .await?;

        let mut coords = Vec::with_capacity(outcome.committed.len());
        for (committed, meta) in outcome.committed.iter().zip(item_meta) {
            let PackItemMeta {
                src_path,
                episode_id: ep_id,
                season: season_num,
                episode: ep_num,
            } = meta;
            self.bus.observe_committed_seq(committed.event.seq);
            let source_title = src_path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| src_path.to_string_lossy().into_owned());
            let _ = self
                .store
                .upsert_history_entry(&HistoryEntryRecord {
                    id: format!("rustarrr:import:{}", committed.media_file.id),
                    source_app: "rustarrr".to_owned(),
                    source_id: format!("import:{}", committed.media_file.id),
                    event_type: "library.imported".to_owned(),
                    title_id: Some(title.id.clone()),
                    episode_id: ep_id,
                    source_title: Some(source_title),
                    quality: None,
                    languages: Vec::new(),
                    custom_format_score: None,
                    download_id: download_id.clone(),
                    occurred_at: committed.media_file.imported_at,
                    payload: json!({
                        "media_file_id": committed.media_file.id,
                        "path": committed.media_file.path,
                        "source_path": src_path.to_string_lossy(),
                    }),
                })
                .await;
            coords.push((season_num, ep_num));
        }

        Ok((outcome, coords))
    }

    pub async fn library_import(
        &self,
        input: LibraryImportInput,
    ) -> Result<LibraryImportOutput, LibraryImportFailure> {
        let Some(title) = self.store.get_title(&input.title_id).await.ok().flatten() else {
            return Err(LibraryImportFailure::TitleNotFound {
                title_id: input.title_id,
            });
        };

        let Some(roots) = self.import_roots.clone() else {
            return Err(LibraryImportFailure::ImportFailed {
                message: "Import roots are not configured (set RUSTARRR_LIBRARY_ROOT and RUSTARRR_DOWNLOAD_ROOT).".to_owned(),
            });
        };
        if roots.library_roots.is_empty() {
            return Err(LibraryImportFailure::ImportFailed {
                message: "No library root configured for import.".to_owned(),
            });
        }

        let mode = if input.hardlink.unwrap_or(false) {
            ImportMode::Hardlink {
                allow_copy_fallback: true,
            }
        } else {
            ImportMode::MoveAndRemove
        };

        let raw_source = PathBuf::from(&input.source_path);
        if raw_source.is_dir()
            && input.season.is_none()
            && input.episode.is_none()
            && title.kind != DomainMediaKind::Movie
        {
            let (pack_outcome, coords) = self
                .import_pack_for_title(&title, &raw_source, None, mode)
                .await
                .map_err(|err| match err {
                    MediaImportError::ChecksumMismatch { .. } | MediaImportError::Probe(_) => {
                        LibraryImportFailure::VerificationFailed {
                            message: err.to_string(),
                        }
                    }
                    other => LibraryImportFailure::ImportFailed {
                        message: other.to_string(),
                    },
                })?;

            let first = pack_outcome.committed.first().ok_or_else(|| {
                LibraryImportFailure::ImportFailed {
                    message: "pack import committed zero files".to_owned(),
                }
            })?;
            let total_size: u64 = pack_outcome
                .committed
                .iter()
                .map(|c| c.media_file.size_bytes)
                .sum();
            let imported_files: Vec<ImportedFileSummary> = pack_outcome
                .committed
                .iter()
                .zip(coords)
                .map(|(c, (season, episode))| ImportedFileSummary {
                    media_file_id: c.media_file.id.clone(),
                    destination_path: c.media_file.path.clone(),
                    size_bytes: c.media_file.size_bytes,
                    crc32: c.media_file.crc32.or(Some(c.crc32)),
                    season,
                    episode,
                })
                .collect();

            return Ok(LibraryImportOutput {
                media_file_id: first.media_file.id.clone(),
                title_id: input.title_id,
                destination_path: first.media_file.path.clone(),
                size_bytes: total_size,
                crc32: first.media_file.crc32.or(Some(first.crc32)),
                jellyfin_notified: self.media_server.is_some()
                    && pack_outcome.jellyfin_sync_warnings.is_empty(),
                imported_files,
            });
        }

        let mut existing_eps = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let (anime_map, enriched_ids) = self.resolve_anime_mapping(&title, &existing_eps).await;

        let (target, naming) = match (input.season, input.episode) {
            (Some(season_num), Some(ep_num)) => {
                let (mapped_season, mapped_ep, mapped_abs) = anime_map
                    .as_ref()
                    .and_then(|map| map.scene_seasonal_to_tvdb(season_num, ep_num))
                    .map(|m| (m.tvdb_season, m.tvdb_episode, m.tvdb_absolute))
                    .unwrap_or((season_num, ep_num, None));
                let episode_id = self
                    .ensure_episode_record(
                        &title,
                        &mut existing_eps,
                        mapped_season,
                        mapped_ep,
                        mapped_abs,
                    )
                    .await
                    .map_err(|err| LibraryImportFailure::ImportFailed {
                        message: err.to_string(),
                    })?;
                (
                    MediaTarget::Episode { id: episode_id },
                    MediaNaming::Episode {
                        show: title.name.clone(),
                        season: mapped_season,
                        episodes: vec![mapped_ep],
                    },
                )
            }
            _ => (
                MediaTarget::Title {
                    id: title.id.clone(),
                },
                MediaNaming::Movie {
                    title: title.name.clone(),
                    year: title.year,
                },
            ),
        };

        let target_episode_abs = match &target {
            MediaTarget::Episode { id } => existing_eps
                .iter()
                .find(|e| e.id == *id)
                .and_then(|e| e.absolute_number),
            MediaTarget::Title { .. } => None,
        };

        let resolved_source = if raw_source.is_dir() {
            let canonical_dir = ensure_contained_in_any_root(&roots.download_roots, &raw_source)
                .map_err(|err| LibraryImportFailure::ImportFailed {
                    message: err.to_string(),
                })?;
            let candidates = discover_importable_media_files(&canonical_dir).map_err(|err| {
                LibraryImportFailure::ImportFailed {
                    message: err.to_string(),
                }
            })?;
            if candidates.is_empty() {
                return Err(LibraryImportFailure::ImportFailed {
                    message: format!(
                        "No non-empty playable media files found in directory '{}'.",
                        input.source_path
                    ),
                });
            }
            if let (Some(season_num), Some(ep_num)) = (input.season, input.episode) {
                let matched: Vec<PathBuf> = candidates
                    .into_iter()
                    .filter(|path| {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or_default();
                        let parsed = parse_release(name, title.kind);
                        (parsed.season == Some(season_num) && parsed.episodes.contains(&ep_num))
                            || target_episode_abs
                                .is_some_and(|abs| parsed.absolute_episodes.contains(&abs))
                    })
                    .collect();
                if matched.len() == 1 {
                    matched[0].clone()
                } else {
                    return Err(LibraryImportFailure::ImportFailed {
                        message: format!(
                            "Found {} candidate files matching S{:02}E{:02} in directory '{}'.",
                            matched.len(),
                            season_num,
                            ep_num,
                            input.source_path
                        ),
                    });
                }
            } else if candidates.len() == 1 {
                candidates[0].clone()
            } else {
                return Err(LibraryImportFailure::ImportFailed {
                    message: format!(
                        "Directory '{}' contains {} playable media files; specify a file path or season/episode.",
                        input.source_path,
                        candidates.len()
                    ),
                });
            }
        } else {
            raw_source
        };

        let outcome = self
            .import_single_file_for_title(SingleFileImportParams {
                title: &title,
                source_path: resolved_source,
                target,
                naming,
                download_id: None,
                mode,
                external_ids: &enriched_ids,
            })
            .await
            .map_err(|err| match err {
                MediaImportError::ChecksumMismatch { .. } | MediaImportError::Probe(_) => {
                    LibraryImportFailure::VerificationFailed {
                        message: err.to_string(),
                    }
                }
                other => LibraryImportFailure::ImportFailed {
                    message: other.to_string(),
                },
            })?;

        Ok(LibraryImportOutput {
            media_file_id: outcome.media_file.id,
            title_id: input.title_id,
            destination_path: outcome.media_file.path,
            size_bytes: outcome.media_file.size_bytes,
            crc32: outcome.media_file.crc32.or(Some(outcome.crc32)),
            jellyfin_notified: self.media_server.is_some()
                && outcome.jellyfin_sync_warning.is_none(),
            imported_files: Vec::new(),
        })
    }

    pub async fn download_list(
        &self,
        input: DownloadListInput,
    ) -> Result<DownloadListOutput, crate::schema::DownloadListFailure> {
        let rows = self
            .store
            .list_downloads_with_targets()
            .await
            .map_err(
                |err| crate::schema::DownloadListFailure::ClientUnavailable {
                    message: err.to_string(),
                },
            )?;
        let items = rows
            .into_iter()
            .map(|row| DownloadItemSummary {
                download_id: row.item.id,
                title_id: row.title_id,
                protocol: from_domain_protocol(row.item.protocol),
                name: row.item.name,
                state: from_domain_download_state(row.item.state),
                progress_bps: row.item.progress_bps,
                total_bytes: row.item.total_bytes,
                downloaded_bytes: row.item.downloaded_bytes,
                output_path: row.item.output_path,
                error: row.item.error,
            })
            .filter(|dl| {
                input.state.is_none_or(|state| dl.state == state)
                    && input.protocol.is_none_or(|proto| dl.protocol == proto)
            })
            .collect();
        Ok(DownloadListOutput { items })
    }

    async fn resolve_target_for_title(
        &self,
        title_id: &str,
        season: Option<u32>,
        episode: Option<u32>,
    ) -> MediaTarget {
        if let (Some(s), Some(e)) = (season, episode)
            && let Ok(eps) = self.store.list_episodes_for_title(title_id).await
            && let Some(found) = eps
                .into_iter()
                .find(|ep| ep.season_number == s && ep.episode_number == e)
        {
            return MediaTarget::Episode { id: found.id };
        }
        MediaTarget::Title {
            id: title_id.to_owned(),
        }
    }

    pub(crate) async fn load_policy_context(
        &self,
        title: &Title,
    ) -> Result<
        (
            rustarrr_policy::ScoringEngine,
            EffectiveQualityProfile,
            Option<String>,
        ),
        String,
    > {
        let packs = self
            .store
            .list_rule_packs()
            .await
            .map_err(|err| err.to_string())?;
        let profile_record = match title.profile_id.as_deref() {
            Some(pid) => self
                .store
                .get_profile(pid)
                .await
                .map_err(|err| format!("failed loading profile '{pid}': {err}"))?
                .ok_or_else(|| format!("configured profile '{pid}' not found"))?,
            None => default_profile_record(),
        };
        let profile = profile_record_to_effective_profile(&profile_record, title.kind);
        let engine = build_scoring_engine_for_profile(&profile, title.kind, &packs)?;
        let original_language = self
            .store
            .get_title_original_language(&title.id)
            .await
            .map_err(|err| format!("failed loading original language for '{}': {err}", title.id))?;
        Ok((engine, profile, original_language))
    }

    async fn sync_indexer_backoff_to_store(&self, indexer_ids: &[String]) {
        let _guard = self.backoff_persist_lock.lock().await;
        for indexer_id in indexer_ids {
            let state = {
                let rt = self.indexers.read().await;
                rt.manager.backoff_state(indexer_id)
            };
            let Some(state) = state else {
                continue;
            };
            let (next_retry, last_error) = match state {
                BackoffState::Healthy => (None, None),
                BackoffState::Degraded {
                    next_retry_at,
                    last_cause,
                    ..
                }
                | BackoffState::Tripped {
                    next_retry_at,
                    last_cause,
                    ..
                }
                | BackoffState::Probing {
                    next_retry_at,
                    last_cause,
                    ..
                } => (Some(next_retry_at), Some(last_cause)),
            };
            let component = format!("indexer:backoff:{indexer_id}");
            match self.store.get_indexer(indexer_id).await {
                Ok(Some(mut rec)) => {
                    if rec.backoff_until != next_retry || rec.last_error != last_error {
                        rec.backoff_until = next_retry;
                        rec.last_error = last_error;
                        match self.store.upsert_indexer(&rec).await {
                            Ok(_) => self.clear_startup_issue(&component),
                            Err(err) => self.record_startup_issue(HealthIssue {
                                component,
                                severity: HealthSeverity::Warning,
                                cause: format!("Failed persisting indexer backoff state: {err}"),
                                retry_after: None,
                            }),
                        }
                    } else {
                        self.clear_startup_issue(&component);
                    }
                }
                Ok(None) => self.clear_startup_issue(&component),
                Err(err) => self.record_startup_issue(HealthIssue {
                    component,
                    severity: HealthSeverity::Warning,
                    cause: format!("Failed reading indexer record for backoff sync: {err}"),
                    retry_after: None,
                }),
            }
        }
    }

    pub(crate) async fn persist_indexer_outcomes(&self, outcomes: &[IndexerOutcome]) {
        let ids: Vec<String> = outcomes
            .iter()
            .map(|o| match o {
                IndexerOutcome::Succeeded { indexer_id, .. }
                | IndexerOutcome::Failed { indexer_id, .. }
                | IndexerOutcome::BackedOff { indexer_id, .. } => indexer_id.clone(),
            })
            .collect();
        self.sync_indexer_backoff_to_store(&ids).await;
    }

    pub async fn download_releases(
        &self,
        input: DownloadReleasesInput,
    ) -> Result<DownloadReleasesOutput, DownloadReleasesFailure> {
        self.download_releases_with_search_status(input)
            .await
            .map(|(output, _)| output)
    }

    pub(crate) async fn download_releases_with_search_status(
        &self,
        input: DownloadReleasesInput,
    ) -> Result<(DownloadReleasesOutput, bool), DownloadReleasesFailure> {
        let Some(title) = self.store.get_title(&input.title_id).await.ok().flatten() else {
            return Err(DownloadReleasesFailure::TitleNotFound {
                title_id: input.title_id,
            });
        };

        let target = self
            .resolve_target_for_title(&title.id, input.season, input.episode)
            .await;
        let seasons = self
            .store
            .list_seasons_for_title(&title.id)
            .await
            .unwrap_or_default();
        let episodes = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let media_files = self
            .store
            .list_media_files_for_title(&title.id)
            .await
            .unwrap_or_default();
        let wanted_seasons =
            compute_wanted_seasons(&seasons, &episodes, &media_files, input.season);
        let (engine, policy_profile, original_language) = self
            .load_policy_context(&title)
            .await
            .map_err(|msg| DownloadReleasesFailure::IndexerUnavailable {
                message: format!("policy engine compile failed: {msg}"),
            })?;

        let mut evaluated_by_guid: BTreeMap<String, EvaluatedRelease> = BTreeMap::new();
        let title_history = self
            .store
            .list_provenance_history_for_title(&title.id)
            .await
            .unwrap_or_default();
        let mut derived_existing_cache: HashMap<String, DerivedExistingRelease> = HashMap::new();

        let live_report = {
            let rt = self.indexers.read().await;
            if rt.manager.is_empty() {
                None
            } else {
                let query = IndexerQuery {
                    text: Some(title.name.clone()),
                    kind: Some(title.kind),
                    imdb_id: title.external_ids.imdb.clone(),
                    tmdb_id: title.external_ids.tmdb,
                    tvdb_id: title.external_ids.tvdb,
                    season: input.season,
                    episode: input.episode,
                    categories: Vec::new(),
                    limit: Some(100),
                };
                Some(rt.manager.search_filtered(&query, None).await)
            }
        };

        let search_attempted = live_report.as_ref().is_some_and(|report| {
            report
                .outcomes
                .iter()
                .any(|o| !matches!(o, IndexerOutcome::BackedOff { .. }))
        });

        if let Some(report) = live_report {
            self.persist_indexer_outcomes(&report.outcomes).await;
            let mut batch_evals = Vec::with_capacity(report.releases.len());
            for rel in report.releases {
                let pre_parsed = parse_release(&rel.title, title.kind);
                let existing_derived = select_existing_media_file_for_release(
                    title.kind,
                    &pre_parsed,
                    &target,
                    &episodes,
                    &media_files,
                )
                .and_then(|mf| {
                    if let Some(cached) = derived_existing_cache.get(&mf.file.id) {
                        return Some(cached.clone());
                    }
                    let recorded_title = recorded_release_title_for_media_file(mf, &title_history);
                    let derived = derive_existing_release(
                        &engine,
                        &policy_profile,
                        title.kind,
                        &mf.file,
                        original_language.as_deref(),
                        recorded_title,
                    )
                    .ok()?;
                    derived_existing_cache.insert(mf.file.id.clone(), derived.clone());
                    Some(derived)
                });
                let Ok((parsed, decision)) = evaluate_release_for_title_with_context(
                    &engine,
                    &policy_profile,
                    &title,
                    &episodes,
                    &ReleaseEvalContext {
                        release_title: &rel.title,
                        size_bytes: rel.size_bytes,
                        original_language: original_language.as_deref(),
                        existing: existing_derived.as_ref(),
                        wanted_seasons: &wanted_seasons,
                    },
                ) else {
                    continue;
                };
                let release_id = release_record_id(&rel.indexer_id, &rel.guid);
                evaluated_by_guid.insert(
                    rel.guid.clone(),
                    EvaluatedRelease {
                        release_guid: rel.guid.clone(),
                        indexer_id: rel.indexer_id.clone(),
                        title: rel.title.clone(),
                        size_bytes: rel.size_bytes,
                        seeders: rel.seeders,
                        decision: from_domain_decision(&decision),
                    },
                );
                batch_evals.push(StoreReleaseEvaluationInput {
                    release_id,
                    release: rel,
                    parsed: Some(parsed),
                    target: target.clone(),
                    decision,
                });
            }
            let _ = self
                .store
                .record_release_evaluations_batch(&batch_evals)
                .await;
        }

        if let Ok(stored) = self.store.list_releases_for_target(&target).await {
            for item in stored {
                evaluated_by_guid
                    .entry(item.release.guid.clone())
                    .or_insert_with(|| EvaluatedRelease {
                        release_guid: item.release.guid,
                        indexer_id: item.release.indexer_id,
                        title: item.release.title,
                        size_bytes: item.release.size_bytes,
                        seeders: item.release.seeders,
                        decision: from_domain_decision(&item.decision),
                    });
            }
        }

        let include_rejected = input.include_rejected.unwrap_or(false);
        let mut releases: Vec<EvaluatedRelease> = evaluated_by_guid
            .into_values()
            .filter(|rel| include_rejected || rel.decision.accepted)
            .collect();
        releases.sort_by_key(|a| std::cmp::Reverse(a.decision.total_score));

        Ok((
            DownloadReleasesOutput {
                title_id: input.title_id,
                releases,
            },
            search_attempted,
        ))
    }

    pub async fn download_grab(
        &self,
        input: DownloadGrabInput,
    ) -> Result<DownloadGrabOutput, DownloadGrabFailure> {
        let Some(title) = self.store.get_title(&input.title_id).await.ok().flatten() else {
            return Err(DownloadGrabFailure::ReleaseNotFound {
                release_guid: input.release_guid,
            });
        };

        let mut search_targets = vec![MediaTarget::Title {
            id: title.id.clone(),
        }];
        if let Ok(eps) = self.store.list_episodes_for_title(&title.id).await {
            for ep in eps {
                search_targets.push(MediaTarget::Episode { id: ep.id });
            }
        }

        let mut matched_target: Option<MediaTarget> = None;
        let mut all_candidates = Vec::new();
        for candidate_target in search_targets {
            if let Ok(list) = self.store.list_releases_for_target(&candidate_target).await
                && list.iter().any(|r| r.release.guid == input.release_guid)
            {
                matched_target = Some(candidate_target);
                all_candidates = list;
                break;
            }
        }

        let Some(target) = matched_target else {
            return Err(DownloadGrabFailure::ReleaseNotFound {
                release_guid: input.release_guid,
            });
        };

        let seasons = self
            .store
            .list_seasons_for_title(&title.id)
            .await
            .unwrap_or_default();
        let episodes = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default();
        let media_files = self
            .store
            .list_media_files_for_title(&title.id)
            .await
            .unwrap_or_default();
        let explicit_season = match &target {
            MediaTarget::Episode { id } => episodes
                .iter()
                .find(|ep| ep.id == *id)
                .map(|ep| ep.season_number),
            MediaTarget::Title { .. } => None,
        };
        let wanted_seasons =
            compute_wanted_seasons(&seasons, &episodes, &media_files, explicit_season);
        let (engine, policy_profile, original_language) = self
            .load_policy_context(&title)
            .await
            .map_err(|msg| DownloadGrabFailure::ClientUnavailable {
                message: format!("policy engine compile failed: {msg}"),
            })?;

        let title_history = self
            .store
            .list_provenance_history_for_title(&title.id)
            .await
            .unwrap_or_default();
        let mut derived_existing_cache: HashMap<String, DerivedExistingRelease> = HashMap::new();
        let mut batch_evals = Vec::with_capacity(all_candidates.len());
        let mut selected: Option<(
            String,
            IndexerRelease,
            rustarrr_domain::ParsedRelease,
            rustarrr_domain::PolicyDecision,
        )> = None;
        for cand in all_candidates {
            let pre_parsed = parse_release(&cand.release.title, title.kind);
            let existing_derived = select_existing_media_file_for_release(
                title.kind,
                &pre_parsed,
                &target,
                &episodes,
                &media_files,
            )
            .and_then(|mf| {
                if let Some(cached) = derived_existing_cache.get(&mf.file.id) {
                    return Some(cached.clone());
                }
                let recorded_title = recorded_release_title_for_media_file(mf, &title_history);
                let derived = derive_existing_release(
                    &engine,
                    &policy_profile,
                    title.kind,
                    &mf.file,
                    original_language.as_deref(),
                    recorded_title,
                )
                .ok()?;
                derived_existing_cache.insert(mf.file.id.clone(), derived.clone());
                Some(derived)
            });
            let (parsed, decision) = evaluate_release_for_title_with_context(
                &engine,
                &policy_profile,
                &title,
                &episodes,
                &ReleaseEvalContext {
                    release_title: &cand.release.title,
                    size_bytes: cand.release.size_bytes,
                    original_language: original_language.as_deref(),
                    existing: existing_derived.as_ref(),
                    wanted_seasons: &wanted_seasons,
                },
            )
            .map_err(|msg| DownloadGrabFailure::ClientUnavailable {
                message: format!("policy evaluation failed: {msg}"),
            })?;
            if cand.release.guid == input.release_guid {
                selected = Some((
                    cand.release_id.clone(),
                    cand.release.clone(),
                    parsed.clone(),
                    decision.clone(),
                ));
            }
            batch_evals.push(StoreReleaseEvaluationInput {
                release_id: cand.release_id,
                release: cand.release,
                parsed: Some(parsed),
                target: target.clone(),
                decision,
            });
        }
        self.store
            .record_release_evaluations_batch(&batch_evals)
            .await
            .map_err(|err| DownloadGrabFailure::ClientUnavailable {
                message: format!("failed persisting candidate evaluations: {err}"),
            })?;

        let Some((release_id, release, selected_parsed, decision)) = selected else {
            return Err(DownloadGrabFailure::ReleaseNotFound {
                release_guid: input.release_guid,
            });
        };

        if !decision.accepted && !input.force.unwrap_or(false) {
            return Err(DownloadGrabFailure::RejectedByPolicy {
                rejections: decision.rejections,
            });
        }

        let Some(orch) = &self.download_orchestrator else {
            let requested = input.protocol.unwrap_or(DownloadProtocol::RealDebrid);
            return Err(DownloadGrabFailure::ClientUnavailable {
                message: format!("No download client configured for protocol {requested:?}."),
            });
        };
        let protocol = match input.protocol {
            Some(explicit) => explicit,
            None => [
                DownloadProtocol::RealDebrid,
                DownloadProtocol::BitTorrent,
                DownloadProtocol::QBittorrent,
            ]
            .into_iter()
            .find(|p| self.download_clients.contains_key(&to_domain_protocol(*p)))
            .unwrap_or(DownloadProtocol::RealDebrid),
        };
        let domain_proto = to_domain_protocol(protocol);
        let decision_summary = from_domain_decision(&decision);

        if !self.download_clients.contains_key(&domain_proto) {
            return Err(DownloadGrabFailure::ClientUnavailable {
                message: format!("No download client configured for protocol {protocol:?}."),
            });
        }
        let payload_expectation = payload_expectation_for_release(
            title.kind,
            &selected_parsed,
            &episodes,
            &target,
            Utc::now(),
        );
        let download_id = self.alloc_id("dl");
        let spec = StartDownloadSpec::new(
            download_id.clone(),
            domain_proto,
            DownloadRequest {
                release_guid: release.guid.clone(),
                title: release.title.clone(),
                magnet_uri: release.magnet_uri.clone(),
                torrent_url: release.download_url.clone(),
                info_hash: release.info_hash.clone(),
                save_dir: self
                    .import_roots
                    .as_ref()
                    .and_then(|r| r.download_roots.first())
                    .map(|p| p.to_string_lossy().into_owned()),
                sequential: false,
            },
        )
        .with_payload_expectation(payload_expectation)
        .with_release_link(release_id, target);
        let snap = orch.start_download(spec).await.map_err(|err| {
            DownloadGrabFailure::ClientUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(DownloadGrabOutput {
            download_id: snap.download_id,
            release_guid: release.guid,
            protocol: from_domain_protocol(snap.protocol),
            state: from_domain_download_state(snap.state.to_domain_state()),
            decision: decision_summary,
        })
    }

    pub async fn download_magnet(
        &self,
        input: DownloadMagnetInput,
    ) -> Result<DownloadMagnetOutput, DownloadMagnetFailure> {
        if !input.magnet_uri.starts_with("magnet:?") {
            return Err(DownloadMagnetFailure::InvalidMagnet {
                message: "Magnet URI must start with 'magnet:?'.".to_owned(),
            });
        }

        let Some(orch) = &self.download_orchestrator else {
            let requested = input.protocol.unwrap_or(DownloadProtocol::BitTorrent);
            return Err(DownloadMagnetFailure::ClientUnavailable {
                message: format!("No download client configured for protocol {requested:?}."),
            });
        };
        let protocol = match input.protocol {
            Some(explicit) => explicit,
            None => [
                DownloadProtocol::BitTorrent,
                DownloadProtocol::QBittorrent,
                DownloadProtocol::RealDebrid,
            ]
            .into_iter()
            .find(|p| self.download_clients.contains_key(&to_domain_protocol(*p)))
            .unwrap_or(DownloadProtocol::BitTorrent),
        };
        let domain_proto = to_domain_protocol(protocol);

        let download_id = self.alloc_id("dl");
        let dl_request = DownloadRequest {
            release_guid: download_id.clone(),
            title: input.magnet_uri.clone(),
            magnet_uri: Some(input.magnet_uri.clone()),
            torrent_url: None,
            info_hash: rustarrr_indexers::extract_infohash_from_magnet(&input.magnet_uri),
            save_dir: self
                .import_roots
                .as_ref()
                .and_then(|r| r.download_roots.first())
                .map(|p| p.to_string_lossy().into_owned()),
            sequential: input.sequential.unwrap_or(false),
        };

        if !self.download_clients.contains_key(&domain_proto) {
            return Err(DownloadMagnetFailure::ClientUnavailable {
                message: format!("No download client configured for protocol {protocol:?}."),
            });
        }
        let spec = StartDownloadSpec::new(download_id.clone(), domain_proto, dl_request)
            .with_payload_expectation(PayloadExpectation::AnyVideo);
        let snap = orch.start_download(spec).await.map_err(|err| {
            DownloadMagnetFailure::ClientUnavailable {
                message: err.to_string(),
            }
        })?;
        if let Some(tid) = input.title_id.as_deref() {
            let _ = self
                .store
                .link_download_target(
                    &snap.download_id,
                    &MediaTarget::Title { id: tid.to_owned() },
                )
                .await;
        }
        Ok(DownloadMagnetOutput {
            download_id: snap.download_id,
            protocol: from_domain_protocol(snap.protocol),
            state: from_domain_download_state(snap.state.to_domain_state()),
        })
    }

    pub async fn download_cancel(
        &self,
        input: DownloadCancelInput,
    ) -> Result<DownloadCancelOutput, DownloadCancelFailure> {
        let Some(current) = self
            .store
            .get_download_with_target(&input.download_id)
            .await
            .map_err(|err| DownloadCancelFailure::ClientUnavailable {
                message: err.to_string(),
            })?
        else {
            return Err(DownloadCancelFailure::DownloadNotFound {
                download_id: input.download_id,
            });
        };

        let cur_state = from_domain_download_state(current.item.state);
        let delete_data = input.delete_data.unwrap_or(false);

        let Some(orch) = &self.download_orchestrator else {
            if matches!(
                cur_state,
                DownloadState::Completed | DownloadState::Seeding | DownloadState::Failed
            ) {
                return Err(DownloadCancelFailure::InvalidState {
                    download_id: input.download_id,
                    state: cur_state,
                    message: format!("download is already in terminal state {cur_state:?}"),
                });
            }
            return Err(DownloadCancelFailure::ClientUnavailable {
                message: "No download orchestrator configured to cancel active downloads."
                    .to_owned(),
            });
        };

        orch.cancel_active_download(
            &input.download_id,
            delete_data,
            Some("Cancelled by client".to_owned()),
        )
        .await
        .map_err(|err| match err {
            DownloadError::InvalidTransition { from, .. } => DownloadCancelFailure::InvalidState {
                download_id: input.download_id.clone(),
                state: from_domain_download_state(from.to_domain_state()),
                message: err.to_string(),
            },
            DownloadError::NotFound(_) => {
                if matches!(
                    cur_state,
                    DownloadState::Completed | DownloadState::Seeding | DownloadState::Failed
                ) {
                    DownloadCancelFailure::InvalidState {
                        download_id: input.download_id.clone(),
                        state: cur_state,
                        message: format!("download is already in terminal state {cur_state:?}"),
                    }
                } else {
                    DownloadCancelFailure::ClientUnavailable {
                        message: format!(
                            "Download '{}' is not managed by the active orchestrator.",
                            input.download_id
                        ),
                    }
                }
            }
            other => DownloadCancelFailure::ClientUnavailable {
                message: other.to_string(),
            },
        })?;
        Ok(DownloadCancelOutput {
            download_id: input.download_id,
            cancelled: true,
            deleted_data: delete_data,
        })
    }

    pub async fn stream_find(
        &self,
        input: StreamFindInput,
    ) -> Result<StreamFindOutput, StreamFindFailure> {
        let target = self.resolve_stream_target(&input).await?;

        if input.season.is_none()
            && input.episode.is_none()
            && let Some(streams) = self
                .lookup_cached_streams(&target.title_id, target.imdb_id.as_deref(), None, None)
                .await
        {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams,
            });
        }

        if let Some(streams) = self
            .lookup_cached_streams(
                &target.title_id,
                target.imdb_id.as_deref(),
                target.season,
                target.episode,
            )
            .await
        {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams,
            });
        }

        let Some(resolver) = &self.stream_resolver else {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams: Vec::new(),
            });
        };
        if resolver.is_empty() {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams: Vec::new(),
            });
        }

        let Some(imdb_id) = target.imdb_id.as_deref() else {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams: Vec::new(),
            });
        };

        let cache_key = stream_cache_key(&format!("imdb:{imdb_id}"), target.season, target.episode);
        let key_lock = self.stream_cache_lock(&cache_key).await;
        let _guard = key_lock.lock().await;

        if let Some(streams) = self
            .lookup_cached_streams(
                &target.title_id,
                Some(imdb_id),
                target.season,
                target.episode,
            )
            .await
        {
            return Ok(StreamFindOutput {
                title_id: input.title_id,
                streams,
            });
        }

        let report = resolver
            .query_streams(
                target.kind,
                imdb_id,
                target.season,
                target.episode,
                self.real_debrid_client().map(Arc::as_ref),
            )
            .await;
        self.record_stream_query_health(&report);

        if report.succeeded_addons == 0 && report.failed_addons > 0 {
            let detail = report
                .addon_outcomes
                .iter()
                .filter_map(|o| match &o.outcome {
                    CheckOutcome::Degraded(msg) => Some(msg.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("; ");
            return Err(StreamFindFailure::DebridUnavailable {
                message: if detail.is_empty() {
                    "All configured stream addons failed.".to_owned()
                } else {
                    detail
                },
            });
        }

        let has_playable_cached = report
            .streams
            .iter()
            .any(|s| s.cached && is_http_playback_url(&s.url));
        if let CheckOutcome::Degraded(debrid_err) = &report.debrid_outcome
            && !has_playable_cached
        {
            return Err(StreamFindFailure::DebridUnavailable {
                message: debrid_err.clone(),
            });
        }

        if report.is_complete() {
            self.put_cached_streams(&cache_key, &report.streams, resolver.cache_ttl())
                .await;
        }

        Ok(StreamFindOutput {
            title_id: input.title_id,
            streams: report.streams,
        })
    }

    pub async fn indexer_add(
        &self,
        input: IndexerAddInput,
    ) -> Result<IndexerAddOutput, IndexerAddFailure> {
        let existing = self.store.list_indexers().await.unwrap_or_default();
        if existing
            .iter()
            .any(|idx| idx.name.eq_ignore_ascii_case(&input.name))
        {
            return Err(IndexerAddFailure::AlreadyExists { name: input.name });
        }

        let def_lower = input.definition.trim().to_ascii_lowercase();
        let is_builtin = matches!(def_lower.as_str(), "torznab" | "knaben" | "subsplease");
        if !is_builtin {
            let rt = self.indexers.read().await;
            if let Some(loader) = &rt.definition_loader
                && loader.load(&def_lower).await.is_err()
            {
                return Err(IndexerAddFailure::DefinitionNotFound {
                    definition: input.definition,
                });
            }
        }

        let indexer_id = self.alloc_id("idx");
        let mut settings = serde_json::Map::new();
        if let Some(url) = &input.base_url {
            settings.insert("base_url".to_owned(), json!(url));
        }
        if let Some(solver) = &input.solver_url {
            settings.insert("solver_url".to_owned(), json!(solver));
        }

        let record = IndexerRecord {
            id: indexer_id,
            name: input.name,
            definition: input.definition,
            enabled: input.enabled.unwrap_or(true),
            priority: i32::try_from(input.priority.unwrap_or(50)).unwrap_or(50),
            settings: Value::Object(settings),
            backoff_until: None,
            last_error: None,
        };
        let saved = self.store.upsert_indexer(&record).await.map_err(|_| {
            IndexerAddFailure::DefinitionNotFound {
                definition: record.definition.clone(),
            }
        })?;

        if saved.enabled {
            let component = format!("indexer:{}", saved.id);
            let mut rt = self.indexers.write().await;
            match rt.instantiate_from_record(&saved).await {
                Ok(instance) => {
                    rt.manager.upsert(instance);
                    self.clear_startup_issue(&component);
                }
                Err(err) => {
                    self.record_startup_issue(HealthIssue {
                        component,
                        severity: HealthSeverity::Warning,
                        cause: format!("Failed initializing indexer '{}': {err}", saved.name),
                        retry_after: None,
                    });
                }
            }
        }

        Ok(IndexerAddOutput {
            indexer: indexer_record_to_schema(&saved),
        })
    }

    pub async fn indexer_list(
        &self,
        input: IndexerListInput,
    ) -> Result<IndexerListOutput, IndexerListFailure> {
        let enabled_only = input.enabled_only.unwrap_or(false);
        let records = self.store.list_indexers().await.map_err(|err| {
            IndexerListFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        let items = records
            .iter()
            .filter(|idx| !enabled_only || idx.enabled)
            .map(indexer_record_to_schema)
            .collect();
        Ok(IndexerListOutput { items })
    }

    pub async fn indexer_test(
        &self,
        input: IndexerTestInput,
    ) -> Result<IndexerTestOutput, IndexerTestFailure> {
        let Some(record) = self
            .store
            .get_indexer(&input.indexer_id)
            .await
            .ok()
            .flatten()
        else {
            return Err(IndexerTestFailure::IndexerNotFound {
                indexer_id: input.indexer_id,
            });
        };

        let instance = {
            let rt = self.indexers.read().await;
            if let Some(inst) = rt.manager.get(&record.id) {
                inst
            } else {
                rt.instantiate_from_record(&record)
                    .await
                    .map_err(|message| IndexerTestFailure::IndexerUnavailable { message })?
            }
        };

        let started = Instant::now();
        let test_res = instance.test().await;
        if let Err(err) = test_res {
            {
                let rt = self.indexers.read().await;
                let _ = rt.manager.record_test_failure(&record.id, &err);
            }
            self.sync_indexer_backoff_to_store(std::slice::from_ref(&record.id))
                .await;
            let msg = err.to_string();
            if msg.to_ascii_lowercase().contains("solver")
                || msg.to_ascii_lowercase().contains("cloudflare")
            {
                return Err(IndexerTestFailure::SolverUnavailable { message: msg });
            }
            return Err(IndexerTestFailure::IndexerUnavailable { message: msg });
        }

        let sample_count = instance
            .feed()
            .await
            .map(|items| items.len() as u32)
            .unwrap_or(0);
        let latency_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;

        {
            let rt = self.indexers.read().await;
            rt.manager.record_test_success(&record.id);
        }
        self.clear_startup_issue(&format!("indexer:{}", record.id));
        self.sync_indexer_backoff_to_store(std::slice::from_ref(&record.id))
            .await;

        Ok(IndexerTestOutput {
            indexer_id: input.indexer_id,
            reachable: true,
            latency_ms,
            sample_count,
        })
    }

    pub async fn indexer_search(
        &self,
        input: IndexerSearchInput,
    ) -> Result<IndexerSearchOutput, IndexerSearchFailure> {
        if let Some(ids) = input.indexer_ids.as_ref() {
            for id in ids {
                if self.store.get_indexer(id).await.ok().flatten().is_none() {
                    return Err(IndexerSearchFailure::IndexerNotFound {
                        indexer_id: id.clone(),
                    });
                }
            }
        }

        let limit = input.limit.unwrap_or(50) as usize;
        let query = IndexerQuery {
            text: Some(input.query.clone()),
            categories: input.categories.clone().unwrap_or_default(),
            limit: input.limit,
            ..IndexerQuery::default()
        };

        let report = {
            let rt = self.indexers.read().await;
            rt.manager
                .search_filtered(&query, input.indexer_ids.as_deref())
                .await
        };
        self.persist_indexer_outcomes(&report.outcomes).await;
        let releases = report.releases;
        let outcomes = report.outcomes;

        if !outcomes.is_empty()
            && outcomes
                .iter()
                .all(|o| !matches!(o, IndexerOutcome::Succeeded { .. }))
        {
            let first_cause = outcomes
                .first()
                .map(|o| match o {
                    IndexerOutcome::Failed { cause, .. }
                    | IndexerOutcome::BackedOff { cause, .. } => cause.clone(),
                    IndexerOutcome::Succeeded { .. } => String::new(),
                })
                .unwrap_or_else(|| "all indexers unavailable".to_owned());
            return Err(IndexerSearchFailure::IndexerUnavailable {
                message: first_cause,
            });
        }

        let items: Vec<RawIndexerResult> = releases
            .into_iter()
            .take(limit)
            .map(|rel| RawIndexerResult {
                guid: rel.guid,
                indexer_id: rel.indexer_id,
                title: rel.title,
                size_bytes: rel.size_bytes,
                seeders: rel.seeders,
                magnet_uri: rel.magnet_uri,
            })
            .collect();

        Ok(IndexerSearchOutput { items })
    }

    pub(crate) async fn resolve_episode_numbers(
        &self,
        title_id: Option<&str>,
        episode_id: Option<&str>,
    ) -> (Option<u32>, Option<u32>) {
        let (Some(tid), Some(eid)) = (title_id, episode_id) else {
            return (None, None);
        };
        let Ok(episodes) = self.store.list_episodes_for_title(tid).await else {
            return (None, None);
        };
        episodes
            .into_iter()
            .find(|ep| ep.id == eid)
            .map(|ep| (Some(ep.season_number), Some(ep.episode_number)))
            .unwrap_or((None, None))
    }

    pub async fn subtitle_find(
        &self,
        input: SubtitleFindInput,
    ) -> Result<SubtitleFindOutput, SubtitleFindFailure> {
        let Some(mf) = self
            .store
            .get_media_file_record(&input.media_file_id)
            .await
            .ok()
            .flatten()
        else {
            return Err(SubtitleFindFailure::MediaFileNotFound {
                media_file_id: input.media_file_id,
            });
        };

        let title = match mf.title_id.as_deref() {
            Some(tid) => self.store.get_title(tid).await.ok().flatten(),
            None => None,
        };
        let (season, episode) = self
            .resolve_episode_numbers(mf.title_id.as_deref(), mf.episode_id.as_deref())
            .await;

        let media_path = Path::new(&mf.file.path);
        let file_hash = compute_opensubtitles_hash(media_path).ok();
        let file_size_bytes = std::fs::metadata(media_path)
            .map(|m| m.len())
            .ok()
            .or(Some(mf.file.size_bytes));
        let query = SubtitleQuery {
            title: title
                .as_ref()
                .map(|t| t.name.clone())
                .unwrap_or_else(|| mf.file.path.clone()),
            kind: title
                .as_ref()
                .map(|t| t.kind)
                .unwrap_or(DomainMediaKind::Movie),
            external_ids: title
                .as_ref()
                .map(|t| t.external_ids.clone())
                .unwrap_or_default(),
            season,
            episode,
            file_hash,
            file_size_bytes,
            languages: input.languages.clone(),
        };

        let mut candidates = Vec::new();
        let mut last_err = None;
        let mut any_ok = self.subtitle_providers.is_empty();

        for provider in self.subtitle_providers.iter() {
            match provider.search(&query).await {
                Ok(found) => {
                    any_ok = true;
                    for cand in found {
                        candidates.push(SubtitleCandidateSummary {
                            candidate_id: cand.id,
                            provider: cand.provider,
                            language: cand.language,
                            release_match: cand
                                .release_name
                                .unwrap_or_else(|| mf.file.path.clone()),
                            score: cand.score.clamp(0, 100) as u8,
                            hearing_impaired: cand.hearing_impaired,
                        });
                    }
                }
                Err(err) => last_err = Some(err),
            }
        }

        if !any_ok && let Some(err) = last_err {
            return Err(SubtitleFindFailure::ProviderUnavailable {
                message: err.to_string(),
            });
        }

        Ok(SubtitleFindOutput {
            media_file_id: input.media_file_id,
            candidates,
        })
    }

    pub async fn subtitle_get(
        &self,
        input: SubtitleGetInput,
    ) -> Result<SubtitleGetOutput, SubtitleGetFailure> {
        let Some(mf) = self
            .store
            .get_media_file_record(&input.media_file_id)
            .await
            .ok()
            .flatten()
        else {
            return Err(SubtitleGetFailure::MediaFileNotFound {
                media_file_id: input.media_file_id,
            });
        };

        let title = match mf.title_id.as_deref() {
            Some(tid) => self.store.get_title(tid).await.ok().flatten(),
            None => None,
        };
        let (season, episode) = self
            .resolve_episode_numbers(mf.title_id.as_deref(), mf.episode_id.as_deref())
            .await;
        let lang = normalize_language_code(&input.language);
        let library_roots = self
            .import_roots
            .as_ref()
            .map(|r| r.library_roots.clone())
            .filter(|r| !r.is_empty())
            .or_else(|| {
                Path::new(&mf.file.path)
                    .parent()
                    .map(|p| vec![p.to_path_buf()])
            })
            .unwrap_or_default();

        let providers: Vec<Arc<dyn SubtitleProvider>> = if input.extract_embedded.unwrap_or(false) {
            Vec::new()
        } else if let Some(cand_id) = input.candidate_id.as_deref() {
            self.subtitle_providers
                .iter()
                .map(|p| {
                    Arc::new(SingleCandidateSubtitleProvider {
                        candidate_id: cand_id.to_owned(),
                        language: lang.clone(),
                        inner: Arc::clone(p),
                    }) as Arc<dyn SubtitleProvider>
                })
                .collect()
        } else {
            (*self.subtitle_providers).clone()
        };
        let translator = if input.allow_translate == Some(false) {
            None
        } else {
            self.subtitle_translator.clone()
        };

        let pipeline = SubtitlePipeline::new(
            (*self.store).clone(),
            SubtitlePipelineConfig {
                library_roots,
                cache_dir: self.subtitle_cache_dir.clone(),
                guard: GuardConfig::default(),
                sync: SyncConfig::default(),
                enable_audio_sync: false,
            },
            providers,
            translator,
        )
        .map_err(|err| SubtitleGetFailure::ProviderUnavailable {
            message: err.to_string(),
        })?;

        let query = SubtitleQuery {
            title: title
                .as_ref()
                .map(|t| t.name.clone())
                .unwrap_or_else(|| mf.file.path.clone()),
            kind: title
                .as_ref()
                .map(|t| t.kind)
                .unwrap_or(DomainMediaKind::Movie),
            external_ids: title
                .as_ref()
                .map(|t| t.external_ids.clone())
                .unwrap_or_default(),
            season,
            episode,
            file_hash: None,
            file_size_bytes: Some(mf.file.size_bytes),
            languages: vec![lang.clone()],
        };

        let report = pipeline
            .ensure_subtitles(rustarrr_subtitles::EnsureSubtitlesRequest {
                media_file_id: mf.file.id.clone(),
                media_path: PathBuf::from(&mf.file.path),
                query,
                wanted_languages: vec![lang.clone()],
            })
            .await
            .map_err(|err| SubtitleGetFailure::SubtitleGuardFailed {
                reason: err.to_string(),
            })?;

        let outcome = report.outcomes.into_iter().next().ok_or_else(|| {
            SubtitleGetFailure::SubtitleLanguageNotFound {
                language: lang.clone(),
            }
        })?;

        let Some(saved_sub) = outcome.subtitle_file else {
            if !outcome.rejections.is_empty() {
                return Err(SubtitleGetFailure::SubtitleGuardFailed {
                    reason: outcome.rejections.join("; "),
                });
            }
            return Err(SubtitleGetFailure::SubtitleLanguageNotFound { language: lang });
        };

        let required = if !mf.required_subtitle_languages.is_empty() {
            mf.required_subtitle_languages
        } else if let Some(tid) = mf.title_id.as_deref() {
            self.required_languages_for_title(tid).await
        } else {
            Vec::new()
        };
        let all_subs = self
            .store
            .list_subtitles_for_media_file(&mf.file.id)
            .await
            .unwrap_or_default();
        let ready = required
            .iter()
            .all(|req| all_subs.iter().any(|s| s.language == *req && s.verified));

        Ok(SubtitleGetOutput {
            subtitle: from_domain_subtitle(&saved_sub),
            ready,
        })
    }

    pub async fn subtitle_sync(
        &self,
        input: SubtitleSyncInput,
    ) -> Result<SubtitleSyncOutput, SubtitleSyncFailure> {
        let Some(mut sub) = self
            .store
            .get_subtitle_file(&input.subtitle_id)
            .await
            .ok()
            .flatten()
        else {
            return Err(SubtitleSyncFailure::SubtitleFileNotFound {
                subtitle_id: input.subtitle_id,
            });
        };

        let raw = std::fs::read(&sub.path).map_err(|err| SubtitleSyncFailure::SyncFailed {
            message: format!("failed reading subtitle {}: {err}", sub.path),
        })?;
        let decoded = decode_and_repair_subtitle(&raw, &sub.language).map_err(|err| {
            SubtitleSyncFailure::SyncFailed {
                message: err.to_string(),
            }
        })?;
        let cues =
            parse_subtitles(&decoded.text).map_err(|err| SubtitleSyncFailure::SyncFailed {
                message: err.to_string(),
            })?;

        let mf = self
            .store
            .get_media_file_record(&sub.media_file_id)
            .await
            .ok()
            .flatten();
        let requested_mode = input.mode.unwrap_or(SubtitleSyncMode::Auto);
        let sync_cfg = SyncConfig::default();

        let ref_cues = if let Some(ref mf_rec) = mf {
            let media_path = PathBuf::from(&mf_rec.file.path);
            let embedded =
                tokio::task::spawn_blocking(move || extract_embedded_subtitle(&media_path, "en"))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .flatten()
                    .map(|ext| ext.cues);
            if embedded.is_some() {
                embedded
            } else {
                let siblings = self
                    .store
                    .list_subtitles_for_media_file(&mf_rec.file.id)
                    .await
                    .unwrap_or_default();
                siblings
                    .into_iter()
                    .find(|s| s.language == "en" && s.verified && s.id != sub.id)
                    .and_then(|en_sub| std::fs::read(&en_sub.path).ok())
                    .and_then(|bytes| decode_and_repair_subtitle(&bytes, "en").ok())
                    .and_then(|d| parse_subtitles(&d.text).ok())
            }
        } else {
            None
        };

        let (aligned_cues, offset_ms, mode_used) = match requested_mode {
            SubtitleSyncMode::Cue => {
                let reference = ref_cues.as_deref().unwrap_or(&cues);
                let out = align_cues_to_reference(&cues, reference, &sync_cfg).map_err(|err| {
                    SubtitleSyncFailure::SyncFailed {
                        message: err.to_string(),
                    }
                })?;
                (out.cues, out.offset_ms, SubtitleSyncMode::Cue)
            }
            SubtitleSyncMode::Audio => {
                let media_path = mf
                    .as_ref()
                    .map(|m| PathBuf::from(&m.file.path))
                    .ok_or_else(|| SubtitleSyncFailure::SyncFailed {
                        message: "media file not found for audio sync".to_owned(),
                    })?;
                let cues_clone = cues.clone();
                let out = tokio::task::spawn_blocking(move || {
                    align_cues_to_audio(&cues_clone, &media_path, &sync_cfg)
                })
                .await
                .map_err(|err| SubtitleSyncFailure::SyncFailed {
                    message: err.to_string(),
                })?
                .map_err(|err| SubtitleSyncFailure::SyncFailed {
                    message: err.to_string(),
                })?;
                (out.cues, out.offset_ms, SubtitleSyncMode::Audio)
            }
            SubtitleSyncMode::Auto => {
                if let Some(reference) = ref_cues.as_deref() {
                    let out =
                        align_cues_to_reference(&cues, reference, &sync_cfg).map_err(|err| {
                            SubtitleSyncFailure::SyncFailed {
                                message: err.to_string(),
                            }
                        })?;
                    (out.cues, out.offset_ms, SubtitleSyncMode::Cue)
                } else if let Some(ref mf_rec) = mf {
                    let media_path = PathBuf::from(&mf_rec.file.path);
                    let cues_clone = cues.clone();
                    match tokio::task::spawn_blocking(move || {
                        align_cues_to_audio(&cues_clone, &media_path, &sync_cfg)
                    })
                    .await
                    {
                        Ok(Ok(out)) => (out.cues, out.offset_ms, SubtitleSyncMode::Audio),
                        _ => (cues, 0, SubtitleSyncMode::Auto),
                    }
                } else {
                    (cues, 0, SubtitleSyncMode::Auto)
                }
            }
        };

        let formatted = format_srt(&aligned_cues);
        std::fs::write(&sub.path, formatted.as_bytes()).map_err(|err| {
            SubtitleSyncFailure::SyncFailed {
                message: format!("failed writing synced subtitle {}: {err}", sub.path),
            }
        })?;
        sub.synced = true;
        self.store.upsert_subtitle_file(&sub).await.map_err(|err| {
            SubtitleSyncFailure::SyncFailed {
                message: err.to_string(),
            }
        })?;

        Ok(SubtitleSyncOutput {
            subtitle_id: input.subtitle_id,
            offset_ms,
            mode_used,
            synced: true,
        })
    }

    pub async fn subtitle_check(
        &self,
        input: SubtitleCheckInput,
    ) -> Result<SubtitleCheckOutput, SubtitleCheckFailure> {
        let Some(sub) = self
            .store
            .get_subtitle_file(&input.subtitle_id)
            .await
            .ok()
            .flatten()
        else {
            return Err(SubtitleCheckFailure::SubtitleFileNotFound {
                subtitle_id: input.subtitle_id,
            });
        };

        let raw =
            std::fs::read(&sub.path).map_err(|err| SubtitleCheckFailure::SubtitleGuardFailed {
                reason: format!("failed reading subtitle {}: {err}", sub.path),
            })?;
        let decoded = decode_and_repair_subtitle(&raw, &sub.language).map_err(|err| {
            SubtitleCheckFailure::SubtitleGuardFailed {
                reason: err.to_string(),
            }
        })?;
        let cues = parse_subtitles(&decoded.text).map_err(|err| {
            SubtitleCheckFailure::SubtitleGuardFailed {
                reason: err.to_string(),
            }
        })?;

        let combined_text: String = cues
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let analysis = analyze_script(&combined_text, &sub.language);
        let script_share_pct = (analysis.target_share * 100.0).round().clamp(0.0, 100.0) as u8;
        let mut issues = Vec::new();
        let passed = match verify_script_share(&cues, &sub.language, &GuardConfig::default()) {
            Ok(_) => true,
            Err(err) => {
                issues.push(err.to_string());
                false
            }
        };

        Ok(SubtitleCheckOutput {
            subtitle_id: sub.id,
            language: sub.language,
            passed,
            script_share_pct,
            encoding_repaired: decoded.repaired_encoding.is_some(),
            issues,
        })
    }

    pub async fn profile_list(&self) -> Result<ProfileListOutput, ProfileListFailure> {
        let profiles = self.store.list_profiles().await.map_err(|err| {
            ProfileListFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(ProfileListOutput {
            items: profiles.iter().map(profile_record_to_schema).collect(),
        })
    }

    pub async fn profile_set(
        &self,
        input: ProfileSetInput,
    ) -> Result<ProfileSetOutput, ProfileSetFailure> {
        let existing = self
            .store
            .get_profile(&input.profile_id)
            .await
            .ok()
            .flatten();
        let kind = existing
            .as_ref()
            .map(|p| p.kind)
            .unwrap_or(DomainMediaKind::Movie);
        let mut config = existing
            .as_ref()
            .map(|p| p.config.clone())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if let Some(obj) = config.as_object_mut() {
            obj.insert("cutoff".to_owned(), json!(input.cutoff));
            obj.insert("cutoff_name".to_owned(), json!(input.cutoff));
            obj.insert(
                "min_format_score".to_owned(),
                json!(input.min_custom_format_score),
            );
        }

        let record = ProfileRecord {
            id: input.profile_id,
            name: input.name,
            kind,
            cutoff_score: existing.as_ref().map(|p| p.cutoff_score).unwrap_or(0),
            upgrade_allowed: input.upgrade_allowed,
            required_subtitle_languages: input.wanted_subtitle_languages,
            config,
        };
        let saved = self.store.upsert_profile(&record).await.map_err(|err| {
            ProfileSetFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(ProfileSetOutput {
            profile: profile_record_to_schema(&saved),
        })
    }

    pub async fn policy_list(&self) -> Result<PolicyListOutput, PolicyListFailure> {
        let packs = self.store.list_rule_packs().await.map_err(|err| {
            PolicyListFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(PolicyListOutput {
            items: packs.iter().map(rule_pack_to_schema).collect(),
        })
    }

    pub async fn policy_set(
        &self,
        input: PolicySetInput,
    ) -> Result<PolicySetOutput, PolicySetFailure> {
        let rego_source = resolve_builtin_policy_source(&input.rego_source)
            .map(str::to_owned)
            .unwrap_or(input.rego_source);
        if let Err(message) = validate_policy_source(&input.policy_id, input.kind, &rego_source) {
            return Err(PolicySetFailure::InvalidPolicy { message });
        }

        let version = match input.kind {
            crate::schema::PolicyKind::Scoring => "scoring-v1".to_owned(),
            crate::schema::PolicyKind::Lifecycle => "lifecycle-v1".to_owned(),
        };
        let record = RulePackRecord {
            id: input.policy_id,
            name: input.name,
            version,
            enabled: input.enabled,
            rego_source,
            updated_at: Utc::now(),
        };
        let saved = self.store.upsert_rule_pack(&record).await.map_err(|err| {
            PolicySetFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;
        Ok(PolicySetOutput {
            policy: PolicyPack {
                policy_id: saved.id,
                name: saved.name,
                kind: input.kind,
                rego_source: saved.rego_source,
                enabled: saved.enabled,
            },
        })
    }

    pub async fn health_get(&self) -> Result<HealthGetOutput, HealthGetFailure> {
        let _ = self.store.event_log_bounds().await.map_err(|err| {
            HealthGetFailure::StoreUnavailable {
                message: err.to_string(),
            }
        })?;

        let mut issues = Vec::new();
        let mut seen_components = BTreeSet::new();

        if !self.bus.is_healthy() {
            seen_components.insert("event_bus".to_owned());
            issues.push(HealthIssue {
                component: "event_bus".to_owned(),
                severity: HealthSeverity::Error,
                cause: "SurrealDB LIVE SELECT event pump stopped unexpectedly".to_owned(),
                retry_after: None,
            });
        }

        {
            let rt = self.indexers.read().await;
            for issue in rt.manager.health_issues() {
                seen_components.insert(issue.component.clone());
                issues.push(from_domain_health_issue(issue));
            }
        }

        let now = Utc::now();
        if let Ok(indexers) = self.store.list_indexers().await {
            for idx in indexers {
                if !idx.enabled {
                    continue;
                }
                let component = format!("indexer:{}", idx.id);
                if seen_components.contains(&component) {
                    continue;
                }
                if let Some(until) = idx.backoff_until
                    && until > now
                {
                    seen_components.insert(component.clone());
                    issues.push(HealthIssue {
                        component,
                        severity: HealthSeverity::Warning,
                        cause: idx
                            .last_error
                            .unwrap_or_else(|| "Indexer backed off".to_owned()),
                        retry_after: Some(until.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    });
                }
            }
        }

        {
            let startup = self
                .startup_issues
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (comp, issue) in startup.iter() {
                if seen_components.insert(comp.clone()) {
                    issues.push(issue.clone());
                }
            }
        }

        if let Some(orch) = &self.download_orchestrator {
            for snap in orch.list_snapshots().await {
                if snap.state == OrchestratorState::Failed
                    && let Some(cause) = snap.failure_cause
                    && self
                        .store
                        .get_download(&snap.download_id)
                        .await
                        .ok()
                        .flatten()
                        .is_some()
                {
                    let component = format!("download:{}", snap.download_id);
                    if seen_components.insert(component.clone()) {
                        issues.push(HealthIssue {
                            component,
                            severity: HealthSeverity::Warning,
                            cause: cause.to_string(),
                            retry_after: None,
                        });
                    }
                }
            }
        }

        let healthy = issues
            .iter()
            .all(|issue| issue.severity == HealthSeverity::Ok);
        Ok(HealthGetOutput { healthy, issues })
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
        } else {
            run_import(&self.store, &cfg).await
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
        let report = build_shadow_diff_report(
            &self.store,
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
            total_intentional_improvements: report.total_intentional_improvements,
            total_regressions: report.total_regressions,
            total_feed_evaluated: report.total_feed_evaluated,
            total_history_replay_evaluated: report.total_history_replay_evaluated,
            total_feed_indexers_ok: report.total_feed_indexers_ok,
            total_feed_indexers_failed: report.total_feed_indexers_failed,
            feed_errors: report.feed_errors,
            by_kind: report.by_kind,
            by_improvement_reason: report.by_improvement_reason,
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
                    improvement_reason: div.improvement_reason,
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

fn is_redacted_legacy_indexer(record: &IndexerRecord) -> bool {
    let source_app = record
        .settings
        .get("source_app")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let has_base_url = record
        .settings
        .get("base_url")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    matches!(source_app, "radarr" | "sonarr") && !has_base_url
}

pub(crate) struct TargetGrabGuard {
    locks: Arc<std::sync::Mutex<BTreeSet<String>>>,
    key: String,
}

impl Drop for TargetGrabGuard {
    fn drop(&mut self) {
        self.locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.key);
    }
}

pub(crate) struct SingleFileImportParams<'a> {
    pub title: &'a Title,
    pub source_path: PathBuf,
    pub target: MediaTarget,
    pub naming: MediaNaming,
    pub download_id: Option<String>,
    pub mode: ImportMode,
    pub external_ids: &'a rustarrr_domain::ExternalIds,
}

struct PackItemMeta {
    src_path: PathBuf,
    episode_id: Option<String>,
    season: Option<u32>,
    episode: Option<u32>,
}

pub(crate) fn release_record_id(indexer_id: &str, guid: &str) -> String {
    format!(
        "rel-{}",
        crate::importer::fnv1a_64_hex(&format!("{indexer_id}:{guid}"))
    )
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

fn build_legacy_endpoint(
    url: Option<&crate::config::RedactedUrl>,
    api_key: Option<&crate::config::SecretValue>,
) -> Option<AppEndpointConfig> {
    let url = url.map(|u| u.as_str()).filter(|s| !s.is_empty())?;
    let key = api_key
        .map(|k| k.expose())
        .filter(|s| !s.trim().is_empty())?;
    Some(AppEndpointConfig::new(url, key))
}

fn build_import_sources_from_config(config: &RustarrrConfig) -> Option<ImportConfig> {
    let radarr = build_legacy_endpoint(
        config.legacy.radarr.url.as_ref(),
        config.legacy.radarr.api_key.as_ref(),
    );
    let sonarr = build_legacy_endpoint(
        config.legacy.sonarr.url.as_ref(),
        config.legacy.sonarr.api_key.as_ref(),
    );
    let prowlarr = build_legacy_endpoint(
        config.legacy.prowlarr.url.as_ref(),
        config.legacy.prowlarr.api_key.as_ref(),
    );
    let bazarr = build_legacy_endpoint(
        config.legacy.bazarr.url.as_ref(),
        config.legacy.bazarr.api_key.as_ref(),
    );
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

fn build_jellyfin_from_config(
    config: &RustarrrConfig,
) -> Result<Option<JellyfinClient>, StoreError> {
    let Some(url) = config
        .jellyfin
        .url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(key) = config
        .jellyfin
        .api_key
        .as_ref()
        .map(|k| k.expose())
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(None);
    };
    JellyfinClient::new(JellyfinConfig::new(url, key))
        .map(Some)
        .map_err(|err| StoreError::InvalidInput(format!("invalid Jellyfin configuration: {err}")))
}

fn build_metadata_router_from_config(
    config: &RustarrrConfig,
    store: &Store,
) -> Result<Option<MetadataRouter>, StoreError> {
    let mut movie_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();
    let mut series_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();
    let mut anime_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();

    if let Some(url) = config
        .metadata
        .anilist_url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    {
        let mut cfg = AniListConfig::with_endpoint(url);
        if let Some(token) = config
            .metadata
            .anilist_token
            .as_ref()
            .filter(|t| !t.is_empty())
        {
            cfg = cfg.with_access_token(token.expose());
        }
        let p = AniListProvider::new(cfg).map_err(|err| {
            StoreError::InvalidInput(format!("invalid AniList configuration: {err}"))
        })?;
        anime_sources.push(Arc::new(p));
    } else if let Some(token) = config
        .metadata
        .anilist_token
        .as_ref()
        .filter(|t| !t.is_empty())
    {
        let cfg = AniListConfig::default().with_access_token(token.expose());
        let p = AniListProvider::new(cfg).map_err(|err| {
            StoreError::InvalidInput(format!("invalid AniList configuration: {err}"))
        })?;
        anime_sources.push(Arc::new(p));
    }
    if let Some(key) = config
        .metadata
        .tmdb_api_key
        .as_ref()
        .filter(|k| !k.is_empty())
    {
        let p = TmdbProvider::new(TmdbConfig::with_api_key(key.expose())).map_err(|err| {
            StoreError::InvalidInput(format!("invalid TMDB configuration: {err}"))
        })?;
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        movie_sources.push(Arc::clone(&p));
        series_sources.push(p);
    }
    if let Some(key) = config
        .metadata
        .tvdb_api_key
        .as_ref()
        .filter(|k| !k.is_empty())
    {
        let p = TvdbProvider::new(TvdbConfig::new(key.expose())).map_err(|err| {
            StoreError::InvalidInput(format!("invalid TVDB configuration: {err}"))
        })?;
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        series_sources.push(Arc::clone(&p));
        anime_sources.push(p);
    }
    if let Some(url) = config
        .metadata
        .radarr_proxy_url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    {
        let p = RadarrProxyProvider::new(RadarrProxyConfig {
            base_url: url.to_owned(),
            ..RadarrProxyConfig::default()
        })
        .map_err(|err| {
            StoreError::InvalidInput(format!("invalid Radarr proxy configuration: {err}"))
        })?;
        movie_sources.push(Arc::new(p));
    }
    if let Some(url) = config
        .metadata
        .skyhook_url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    {
        let p = SkyHookProvider::new(SkyHookConfig {
            base_url: url.to_owned(),
            ..SkyHookConfig::default()
        })
        .map_err(|err| StoreError::InvalidInput(format!("invalid SkyHook configuration: {err}")))?;
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        series_sources.push(Arc::clone(&p));
        anime_sources.push(p);
    }

    if movie_sources.is_empty() && series_sources.is_empty() && anime_sources.is_empty() {
        if config.metadata.use_proxy {
            let cache = Arc::new(SurrealMetadataCache::new(store.clone()));
            let router = MetadataRouter::default_proxy(cache).map_err(|err| {
                StoreError::InvalidInput(format!(
                    "failed initializing default metadata proxy: {err}"
                ))
            })?;
            return Ok(Some(router));
        }
        return Ok(None);
    }

    if !anime_sources.is_empty()
        && !anime_sources.iter().any(|s| s.id() == "anilist")
        && config.metadata.use_proxy
        && let Ok(p) = AniListProvider::default_provider()
    {
        anime_sources.insert(0, Arc::new(p));
    }

    let mut cfg = MetadataRouterConfig::empty()
        .with_sources_for(DomainMediaKind::Movie, movie_sources)
        .with_sources_for(DomainMediaKind::Series, series_sources)
        .with_sources_for(DomainMediaKind::Anime, anime_sources);
    if let Ok(fribb) = FribbClient::default_client() {
        cfg = cfg.with_fribb(fribb);
    }
    if let Ok(xem) = XemClient::default_client() {
        cfg = cfg.with_xem(xem);
    }
    let cache = Arc::new(SurrealMetadataCache::new(store.clone()));
    Ok(Some(MetadataRouter::new(cfg, cache)))
}

fn build_subtitle_providers_from_config(
    config: &RustarrrConfig,
) -> Result<Vec<Arc<dyn SubtitleProvider>>, StoreError> {
    let mut providers: Vec<Arc<dyn SubtitleProvider>> = Vec::new();
    if let Some(key) = config
        .subtitles
        .opensubtitles_api_key
        .as_ref()
        .filter(|k| !k.is_empty())
    {
        let base_url = config
            .subtitles
            .opensubtitles_url
            .as_ref()
            .map(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("https://api.opensubtitles.com/api/v1");
        let p = OpenSubtitlesProvider::new(OpenSubtitlesConfig::new(base_url, key.expose()))
            .map_err(|err| {
                StoreError::InvalidInput(format!("invalid OpenSubtitles configuration: {err}"))
            })?;
        providers.push(Arc::new(p));
    }
    if let Some(key) = config
        .subtitles
        .subdl_api_key
        .as_ref()
        .filter(|k| !k.is_empty())
    {
        let base_url = config
            .subtitles
            .subdl_url
            .as_ref()
            .map(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("https://api.subdl.com/api/v1/subtitles");
        let p = SubdlProvider::new(SubdlConfig::new(base_url, key.expose())).map_err(|err| {
            StoreError::InvalidInput(format!("invalid SubDL configuration: {err}"))
        })?;
        providers.push(Arc::new(p));
    }
    Ok(providers)
}

fn build_subtitle_translator_from_config(
    config: &RustarrrConfig,
) -> Result<Option<LlmTranslator>, StoreError> {
    let Some(base_url) = config
        .subtitles
        .llm_translate_url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let Some(api_key) = config
        .subtitles
        .llm_translate_api_key
        .as_ref()
        .map(|k| k.expose())
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(None);
    };
    let model = config
        .subtitles
        .llm_translate_model
        .as_deref()
        .unwrap_or("gpt-4o-mini");
    LlmTranslator::new(LlmTranslatorConfig::new(base_url, api_key, model))
        .map(Some)
        .map_err(|err| {
            StoreError::InvalidInput(format!("invalid LLM translator configuration: {err}"))
        })
}

struct EnvDownloadBackend {
    orchestrator: DownloadOrchestrator,
    clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>>,
}

async fn build_downloads_from_config(
    config: &RustarrrConfig,
    store: &Store,
) -> Result<(Option<EnvDownloadBackend>, Vec<HealthIssue>), StoreError> {
    let output_dir = config
        .import
        .download_roots
        .first()
        .cloned()
        .unwrap_or_else(|| std::env::temp_dir().join("rustarrr-downloads"));
    let mut orch = DownloadOrchestrator::new(store.clone(), output_dir.clone());
    let mut clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    let mut issues = Vec::new();

    if let Some(rd_token) = config
        .downloads
        .real_debrid_token
        .as_ref()
        .filter(|t| !t.is_empty())
    {
        match RealDebridClient::new(RealDebridConfig::new(rd_token.expose(), output_dir.clone())) {
            Ok(rd) => {
                let rd = Arc::new(rd);
                orch = orch.with_real_debrid(Arc::clone(&rd));
                clients.insert(DomainProtocol::RealDebrid, rd);
            }
            Err(err) => issues.push(HealthIssue {
                component: "download:real_debrid".to_owned(),
                severity: HealthSeverity::Error,
                cause: format!("Failed initializing Real-Debrid client: {err}"),
                retry_after: None,
            }),
        }
    }

    if config.downloads.bittorrent_enabled {
        let mut bt_cfg = BitTorrentConfig::new(output_dir.clone());
        if let Some(listen) = &config.downloads.bittorrent_listen_addr {
            let addr = listen.trim().parse().map_err(|err| {
                StoreError::InvalidInput(format!(
                    "invalid downloads.bittorrent_listen_addr '{listen}': {err}"
                ))
            })?;
            bt_cfg = bt_cfg.with_listen_addr(addr);
        }
        match BitTorrentClient::new(bt_cfg).await {
            Ok(bt) => {
                let bt = Arc::new(bt);
                orch = orch.with_bittorrent(Arc::clone(&bt));
                clients.insert(DomainProtocol::BitTorrent, bt);
            }
            Err(err) => issues.push(HealthIssue {
                component: "download:bit_torrent".to_owned(),
                severity: HealthSeverity::Error,
                cause: format!("Failed initializing built-in BitTorrent client: {err}"),
                retry_after: None,
            }),
        }
    }

    if let Some(qb_url) = config
        .downloads
        .qbittorrent_url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    {
        let user = config
            .downloads
            .qbittorrent_user
            .as_ref()
            .map(|s| s.expose())
            .unwrap_or_default();
        let pass = config
            .downloads
            .qbittorrent_pass
            .as_ref()
            .map(|s| s.expose())
            .unwrap_or_default();
        match QBittorrentClient::new(QBittorrentConfig::new(qb_url, user, pass)) {
            Ok(qb) => {
                let qb = Arc::new(qb);
                orch = orch.with_qbittorrent(Arc::clone(&qb));
                clients.insert(DomainProtocol::QBittorrent, qb);
            }
            Err(err) => issues.push(HealthIssue {
                component: "download:qbittorrent".to_owned(),
                severity: HealthSeverity::Error,
                cause: format!("Failed initializing qBittorrent client: {err}"),
                retry_after: None,
            }),
        }
    }

    if clients.is_empty() {
        return Ok((None, issues));
    }
    Ok((
        Some(EnvDownloadBackend {
            orchestrator: orch,
            clients,
        }),
        issues,
    ))
}

pub fn shadow_mode_from_env() -> Result<bool, StoreError> {
    match std::env::var_os("RUSTARRR_SHADOW_MODE") {
        None => Ok(false),
        Some(raw) => {
            let text = raw.into_string().map_err(|_| {
                StoreError::InvalidInput("RUSTARRR_SHADOW_MODE must be valid UTF-8".to_owned())
            })?;
            crate::config::parse_strict_bool_value(&text)
                .map(|opt| opt.unwrap_or(false))
                .map_err(|_| {
                    StoreError::InvalidInput(format!(
                        "invalid RUSTARRR_SHADOW_MODE value '{}' (expected true or false)",
                        text.trim()
                    ))
                })
        }
    }
}

async fn open_store_from_config(config: &RustarrrConfig) -> Result<(Store, bool), StoreError> {
    if let Some(ws_url) = config
        .database
        .url
        .as_ref()
        .map(|u| u.as_str())
        .filter(|s| !s.is_empty())
    {
        let mut cfg = StoreConfig::websocket(ws_url.to_owned());
        if let Some(ns) = &config.database.namespace {
            cfg.namespace = ns.clone();
        }
        if let Some(db) = &config.database.name {
            cfg.database = db.clone();
        }
        if let Some(token) = config.database.token.as_ref().filter(|t| !t.is_empty()) {
            cfg = cfg.with_credentials(StoreCredentials::Token(token.expose().to_owned()));
        } else if let (Some(username), Some(password)) = (
            config.database.user.as_ref().filter(|u| !u.is_empty()),
            config.database.pass.as_ref().filter(|p| !p.is_empty()),
        ) {
            cfg = cfg.with_credentials(StoreCredentials::Root {
                username: username.expose().to_owned(),
                password: password.expose().to_owned(),
            });
        }
        return Ok((Store::open(&cfg).await?, true));
    }
    if let Some(db_path) = &config.database.path {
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
