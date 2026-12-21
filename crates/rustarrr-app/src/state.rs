use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use acid_cat_core::{CallFailure, Kind, RunResult, fail};
use chrono::{SecondsFormat, Utc};
use rustarrr_domain::{
    CanonStatus as DomainCanonStatus, DownloadClient, DownloadItem,
    DownloadProtocol as DomainProtocol, DownloadRequest, Episode, ExtensionError, Indexer,
    IndexerQuery, IndexerRelease, MediaKind as DomainMediaKind, MetadataQuery, MetadataSource,
    Season, SubtitleCandidate, SubtitleProvider, SubtitleQuery, Title,
};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadError, DownloadOrchestrator, OrchestratorState,
    PayloadExpectation, QBittorrentClient, QBittorrentConfig, RealDebridClient, RealDebridConfig,
    StartDownloadSpec,
};
use rustarrr_import::{
    ImportError as MediaImportError, ImportMode, ImportRequest, ImportRoots, ImportRunner,
    JellyfinClient, JellyfinConfig, LibraryDeleter, MediaNaming, discover_importable_media_files,
    ensure_contained_in_any_root,
};
use rustarrr_indexers::{BackoffState, DefinitionLoader, IndexerOutcome};
use rustarrr_meta::{
    AniListConfig, AniListProvider, FribbClient, MetadataRouter, MetadataRouterConfig,
    RadarrProxyConfig, RadarrProxyProvider, SkyHookConfig, SkyHookProvider, SurrealMetadataCache,
    TmdbConfig, TmdbProvider, TvdbConfig, TvdbProvider, XemClient,
};
use rustarrr_parse::parse_release;
use rustarrr_store::{
    DeleteScope, HistoryEntryRecord, IndexerRecord, MediaTarget, ProfileRecord,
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
use crate::engines::{
    DerivedExistingRelease, EffectiveQualityProfile, IndexerRuntime, ReleaseEvalContext,
    build_scoring_engine_for_profile, compute_wanted_seasons, default_native_anime_profile_record,
    default_native_media_profile_record, default_native_rule_packs, default_profile_record,
    derive_existing_release, enrich_from_metadata_router, evaluate_release_for_title_with_context,
    external_ids_overlap, external_match_title_id, from_domain_decision,
    from_domain_download_state, from_domain_episode, from_domain_external_ids,
    from_domain_health_issue, from_domain_kind, from_domain_media_file, from_domain_protocol,
    from_domain_subtitle, indexer_record_to_schema, normalize_cutoff_name,
    parse_external_ids_from_title_id, payload_expectation_for_release,
    profile_record_to_effective_profile, profile_record_to_schema,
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
    ImportCompiledPackSummary, IndexerAddFailure, IndexerAddInput, IndexerAddOutput,
    IndexerListFailure, IndexerListInput, IndexerListOutput, IndexerSearchFailure,
    IndexerSearchInput, IndexerSearchOutput, IndexerTestFailure, IndexerTestInput,
    IndexerTestOutput, LibraryAddFailure, LibraryAddInput, LibraryAddOutput, LibraryImportFailure,
    LibraryImportInput, LibraryImportOutput, LibraryItemSummary, LibraryListFailure,
    LibraryListInput, LibraryListOutput, LibraryRemoveFailure, LibraryRemoveInput,
    LibraryRemoveOutput, LibraryStatusFailure, LibraryStatusInput, LibraryStatusOutput, MediaKind,
    MigrateImportFailure, MigrateImportInput, MigrateImportOutput, PolicyListFailure,
    PolicyListOutput, PolicyPack, PolicySetFailure, PolicySetInput, PolicySetOutput,
    ProfileListFailure, ProfileListOutput, ProfileSetFailure, ProfileSetInput, ProfileSetOutput,
    RawIndexerResult, RuleScore, SeasonSummary, ShadowDiffFailure, ShadowDiffInput,
    ShadowDiffOutput, ShadowDivergenceSummary, ShadowRunSummary, StreamFindFailure,
    StreamFindInput, StreamFindOutput, SubtitleCandidateSummary, SubtitleCheckFailure,
    SubtitleCheckInput, SubtitleCheckOutput, SubtitleFindFailure, SubtitleFindInput,
    SubtitleFindOutput, SubtitleGetFailure, SubtitleGetInput, SubtitleGetOutput,
    SubtitleSyncFailure, SubtitleSyncInput, SubtitleSyncMode, SubtitleSyncOutput, TitleFindFailure,
    TitleFindInput, TitleFindOutput, TitleGetFailure, TitleGetInput, TitleGetOutput, TitleMatch,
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

#[derive(Clone)]
pub struct AppContext {
    store: Arc<Store>,
    store_is_durable: bool,
    bus: Arc<StoreEventBus>,
    auth: AuthContext,
    tokens: Arc<RwLock<TokenRegistry>>,
    serving_url: Arc<watch::Sender<Option<String>>>,
    shadow_mode: bool,
    import_sources: Option<Arc<ImportConfig>>,
    metadata_router: Option<Arc<MetadataRouter>>,
    indexers: Arc<AsyncRwLock<IndexerRuntime>>,
    backoff_persist_lock: Arc<AsyncMutex<()>>,
    download_orchestrator: Option<Arc<DownloadOrchestrator>>,
    download_clients: Arc<HashMap<DomainProtocol, Arc<dyn DownloadClient>>>,
    download_poll_interval: Duration,
    import_roots: Option<ImportRoots>,
    media_server: Option<Arc<JellyfinClient>>,
    subtitle_providers: Arc<Vec<Arc<dyn SubtitleProvider>>>,
    subtitle_translator: Option<Arc<LlmTranslator>>,
    subtitle_cache_dir: PathBuf,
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
            import_sources: None,
            metadata_router: None,
            indexers: Arc::new(AsyncRwLock::new(IndexerRuntime::new(
                Duration::from_secs(30),
                None,
            ))),
            backoff_persist_lock: Arc::new(AsyncMutex::new(())),
            download_orchestrator: None,
            download_clients: Arc::new(HashMap::new()),
            download_poll_interval: Duration::from_secs(5),
            import_roots: None,
            media_server: None,
            subtitle_providers: Arc::new(Vec::new()),
            subtitle_translator: None,
            subtitle_cache_dir: cache_dir,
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
        let shadow_mode = shadow_mode_from_env()?;
        let (store, is_durable) = open_store_from_env().await?;
        let store = Arc::new(store);
        let mut ctx = Self::from_store(Arc::clone(&store), is_durable)
            .await?
            .with_shadow_mode(shadow_mode);

        if let Ok(token) = std::env::var("RUSTARRR_API_TOKEN")
            && !token.trim().is_empty()
        {
            ctx.register_token(token, AuthContext::local_operator());
        }
        if let Some(import_cfg) = load_import_sources_from_env() {
            ctx = ctx.with_import_sources(import_cfg);
        }
        if let Some(router) = load_metadata_router_from_env(&store) {
            ctx = ctx.with_metadata_router(Arc::new(router));
        }
        if let Some(roots) = load_import_roots_from_env() {
            ctx = ctx.with_import_roots(roots);
        }
        if let Some(jf) = load_jellyfin_from_env() {
            ctx = ctx.with_media_server(Arc::new(jf));
        }
        if let Some(cache_dir) = env_non_empty("RUSTARRR_SUBTITLE_CACHE_DIR") {
            ctx = ctx.with_subtitle_cache_dir(PathBuf::from(cache_dir));
        }
        let sub_providers = load_subtitle_providers_from_env();
        if !sub_providers.is_empty() {
            ctx = ctx.with_subtitle_providers(sub_providers);
        }
        if let Some(translator) = load_subtitle_translator_from_env() {
            ctx = ctx.with_subtitle_translator(Arc::new(translator));
        }
        let (dl_backend, dl_init_issues) = load_downloads_from_env(&store).await;
        for issue in dl_init_issues {
            ctx.record_startup_issue(issue);
        }
        if let Some(backend) = dl_backend {
            ctx = ctx.with_download_backend(Arc::new(backend.orchestrator), backend.clients);
            ctx.resume_downloads_if_allowed().await;
        }
        if let Some(def_dir) = env_non_empty("RUSTARRR_CARDIGANN_CACHE_DIR")
            && let Ok(loader) =
                DefinitionLoader::new(Some(PathBuf::from(def_dir)), Duration::from_secs(30))
        {
            ctx.set_definition_loader(loader).await;
        }
        if !shadow_mode {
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

    fn record_startup_issue(&self, issue: HealthIssue) {
        self.startup_issues
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(issue.component.clone(), issue);
    }

    fn clear_startup_issue(&self, component: &str) {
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
            Ok(records) => records,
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
        let mut rt = self.indexers.write().await;
        for record in records {
            if !record.enabled || is_redacted_legacy_indexer(&record) {
                continue;
            }
            let component = format!("indexer:{}", record.id);
            if !rt.manager.contains(&record.id) {
                match rt.instantiate_from_record(&record).await {
                    Ok(instance) => {
                        rt.manager.upsert(instance);
                        self.clear_startup_issue(&component);
                    }
                    Err(err) => {
                        self.record_startup_issue(HealthIssue {
                            component,
                            severity: HealthSeverity::Warning,
                            cause: format!("Failed initializing indexer '{}': {err}", record.name),
                            retry_after: None,
                        });
                        continue;
                    }
                }
            }
            rt.manager
                .seed_backoff(&record.id, record.backoff_until, record.last_error.clone());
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

    fn alloc_id(&self, prefix: &str) -> String {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let ts = Utc::now().timestamp_millis();
        format!("{prefix}-{ts}-{n}")
    }

    async fn cached_streams_for(&self, title_id: &str) -> Vec<CachedStream> {
        let Ok(Some(entry)) = self.store.get_metadata_cache("streams", title_id).await else {
            return Vec::new();
        };
        if entry.expires_at <= Utc::now() {
            return Vec::new();
        }
        serde_json::from_str::<Vec<CachedStream>>(&entry.payload).unwrap_or_default()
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
            let streamable = !self.cached_streams_for(&hit.title.id).await.is_empty();
            items.push(TitleMatch {
                title_id: hit.title.id.clone(),
                kind,
                name: hit.title.name.clone(),
                year: hit.title.year,
                external_ids: from_domain_external_ids(&hit.title.external_ids),
                in_library: true,
                monitored: hit.title.monitored,
                streamable,
            });
            library_titles.push(hit.title);
            if items.len() >= limit {
                break;
            }
        }

        if items.len() < limit
            && let Some(router) = &self.metadata_router
        {
            let query = MetadataQuery {
                text: input.query.clone(),
                kind: input.kind.map(to_domain_kind),
                year: input.year,
            };
            match router.search(&query).await {
                Ok(matches) => {
                    for m in matches {
                        if items.len() >= limit {
                            break;
                        }
                        if input.year.is_some_and(|y| m.year != Some(y)) {
                            continue;
                        }
                        let already_in_lib = library_titles.iter().any(|t| {
                            external_ids_overlap(&t.external_ids, &m.external_ids)
                                || (t.kind == m.kind
                                    && t.name.eq_ignore_ascii_case(&m.name)
                                    && t.year == m.year)
                        });
                        if already_in_lib {
                            continue;
                        }
                        let ext_id =
                            external_match_title_id(m.kind, &m.name, m.year, &m.external_ids);
                        let streamable = !self.cached_streams_for(&ext_id).await.is_empty();
                        items.push(TitleMatch {
                            title_id: ext_id,
                            kind: from_domain_kind(m.kind),
                            name: m.name,
                            year: m.year,
                            external_ids: from_domain_external_ids(&m.external_ids),
                            in_library: false,
                            monitored: false,
                            streamable,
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

        let episodes = self
            .store
            .list_episodes_for_title(&title.id)
            .await
            .unwrap_or_default()
            .iter()
            .map(from_domain_episode)
            .collect();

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
            aired_episode_count: title.aired_episode_count,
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

    async fn required_languages_for_title(&self, title_id: &str) -> Vec<String> {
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
        let Some(library_root) = roots.library_roots.first().cloned() else {
            return Err(LibraryImportFailure::ImportFailed {
                message: "No library root configured for import.".to_owned(),
            });
        };

        let (target, naming) = match (input.season, input.episode) {
            (Some(season_num), Some(ep_num)) => {
                let existing_eps = self
                    .store
                    .list_episodes_for_title(&title.id)
                    .await
                    .unwrap_or_default();
                let episode_id = if let Some(existing) = existing_eps
                    .into_iter()
                    .find(|e| e.season_number == season_num && e.episode_number == ep_num)
                {
                    existing.id
                } else {
                    let season_id = format!("{}-s{season_num:02}", title.id);
                    let new_ep_id = format!("{}-s{season_num:02}e{ep_num:02}", title.id);
                    self.store
                        .upsert_season(&Season {
                            id: season_id.clone(),
                            title_id: title.id.clone(),
                            season_number: season_num,
                            monitored: title.monitored,
                        })
                        .await
                        .map_err(|err| LibraryImportFailure::ImportFailed {
                            message: err.to_string(),
                        })?;
                    self.store
                        .upsert_episode(
                            &season_id,
                            &Episode {
                                id: new_ep_id.clone(),
                                title_id: title.id.clone(),
                                season_number: season_num,
                                episode_number: ep_num,
                                absolute_number: (title.kind == DomainMediaKind::Anime)
                                    .then_some(ep_num),
                                name: None,
                                air_date: None,
                                monitored: title.monitored,
                                canon_status: DomainCanonStatus::Unknown,
                            },
                        )
                        .await
                        .map_err(|err| LibraryImportFailure::ImportFailed {
                            message: err.to_string(),
                        })?;
                    new_ep_id
                };
                (
                    MediaTarget::Episode { id: episode_id },
                    MediaNaming::Episode {
                        show: title.name.clone(),
                        season: season_num,
                        episodes: vec![ep_num],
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

        let required_subtitle_languages = self.required_languages_for_title(&title.id).await;
        let media_file_id = self.alloc_id("file");
        let job_id = self.alloc_id("imp");
        let mode = if input.hardlink.unwrap_or(false) {
            ImportMode::Hardlink {
                allow_copy_fallback: true,
            }
        } else {
            ImportMode::MoveAndRemove
        };

        let target_episode_abs = match &target {
            MediaTarget::Episode { id } => self
                .store
                .list_episodes_for_title(&title.id)
                .await
                .ok()
                .and_then(|eps| eps.into_iter().find(|e| e.id == *id))
                .and_then(|e| e.absolute_number),
            MediaTarget::Title { .. } => None,
        };

        let raw_source = PathBuf::from(&input.source_path);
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
        let imported_source_title = resolved_source
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| input.source_path.clone());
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
            .import_file(ImportRequest {
                job_id,
                target,
                download_id: None,
                media_file_id,
                source_path: resolved_source,
                library_root,
                naming,
                mode,
                replace_existing: true,
                required_subtitle_languages,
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
                download_id: None,
                occurred_at: outcome.media_file.imported_at,
                payload: json!({
                    "media_file_id": outcome.media_file.id,
                    "path": outcome.media_file.path,
                    "source_path": input.source_path,
                }),
            })
            .await;

        Ok(LibraryImportOutput {
            media_file_id: outcome.media_file.id,
            title_id: input.title_id,
            destination_path: outcome.media_file.path,
            size_bytes: outcome.media_file.size_bytes,
            crc32: outcome.media_file.crc32.or(Some(outcome.crc32)),
            jellyfin_notified: self.media_server.is_some()
                && outcome.jellyfin_sync_warning.is_none(),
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

    async fn load_policy_context(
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

    async fn persist_indexer_outcomes(&self, outcomes: &[IndexerOutcome]) {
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

        Ok(DownloadReleasesOutput {
            title_id: input.title_id,
            releases,
        })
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
        if self
            .store
            .get_title(&input.title_id)
            .await
            .ok()
            .flatten()
            .is_none()
        {
            return Err(StreamFindFailure::TitleNotFound {
                title_id: input.title_id,
            });
        }
        let streams = self.cached_streams_for(&input.title_id).await;
        Ok(StreamFindOutput {
            title_id: input.title_id,
            streams,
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

    async fn resolve_episode_numbers(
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
        let dialect = match kind {
            DomainMediaKind::Movie => rustarrr_policy::AppDialect::Radarr,
            DomainMediaKind::Series | DomainMediaKind::Anime => rustarrr_policy::AppDialect::Sonarr,
        };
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
            let trimmed_cutoff = input.cutoff.trim();
            if let Some(native_obj) = obj.get_mut("native_profile").and_then(Value::as_object_mut) {
                native_obj.insert("name".to_owned(), json!(input.name));
                native_obj.insert("upgrade_allowed".to_owned(), json!(input.upgrade_allowed));
                let normalized = (!trimmed_cutoff.is_empty()).then(|| {
                    normalize_cutoff_name(trimmed_cutoff, rustarrr_policy::AppDialect::Radarr)
                });
                native_obj.insert("cutoff_name".to_owned(), json!(normalized));
                native_obj.insert(
                    "min_format_score".to_owned(),
                    json!(input.min_custom_format_score),
                );
            }
            if let Some(policy_obj) = obj.get_mut("policy_profile").and_then(Value::as_object_mut) {
                policy_obj.insert("name".to_owned(), json!(input.name));
                policy_obj.insert("upgrade_allowed".to_owned(), json!(input.upgrade_allowed));
                let normalized = (!trimmed_cutoff.is_empty())
                    .then(|| normalize_cutoff_name(trimmed_cutoff, dialect));
                policy_obj.insert("cutoff_name".to_owned(), json!(normalized));
                policy_obj.insert(
                    "min_format_score".to_owned(),
                    json!(input.min_custom_format_score),
                );
            }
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

fn release_record_id(indexer_id: &str, guid: &str) -> String {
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

fn load_import_roots_from_env() -> Option<ImportRoots> {
    let library_roots: Vec<PathBuf> = env_non_empty("RUSTARRR_LIBRARY_ROOT")
        .map(|raw| {
            raw.split(':')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
    let download_roots: Vec<PathBuf> = env_non_empty("RUSTARRR_DOWNLOAD_ROOT")
        .map(|raw| {
            raw.split(':')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
    if library_roots.is_empty() && download_roots.is_empty() {
        return None;
    }
    Some(ImportRoots::new(library_roots, download_roots))
}

fn load_jellyfin_from_env() -> Option<JellyfinClient> {
    let url = env_non_empty("RUSTARRR_JELLYFIN_URL")?;
    let key = env_non_empty("RUSTARRR_JELLYFIN_API_KEY")?;
    JellyfinClient::new(JellyfinConfig::new(url, key)).ok()
}

fn load_metadata_router_from_env(store: &Store) -> Option<MetadataRouter> {
    let mut movie_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();
    let mut series_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();
    let mut anime_sources: Vec<Arc<dyn MetadataSource>> = Vec::new();

    if let Some(url) = env_non_empty("RUSTARRR_ANILIST_URL") {
        let mut cfg = AniListConfig::with_endpoint(url);
        if let Some(token) = env_non_empty("RUSTARRR_ANILIST_TOKEN") {
            cfg = cfg.with_access_token(token);
        }
        if let Ok(p) = AniListProvider::new(cfg) {
            anime_sources.push(Arc::new(p));
        }
    } else if let Some(token) = env_non_empty("RUSTARRR_ANILIST_TOKEN") {
        let cfg = AniListConfig::default().with_access_token(token);
        if let Ok(p) = AniListProvider::new(cfg) {
            anime_sources.push(Arc::new(p));
        }
    }
    if let Some(key) = env_non_empty("RUSTARRR_TMDB_API_KEY")
        && let Ok(p) = TmdbProvider::new(TmdbConfig::with_api_key(key))
    {
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        movie_sources.push(Arc::clone(&p));
        series_sources.push(p);
    }
    if let Some(key) = env_non_empty("RUSTARRR_TVDB_API_KEY")
        && let Ok(p) = TvdbProvider::new(TvdbConfig::new(key))
    {
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        series_sources.push(Arc::clone(&p));
        anime_sources.push(p);
    }
    if let Some(url) = env_non_empty("RUSTARRR_RADARR_PROXY_URL")
        && let Ok(p) = RadarrProxyProvider::new(RadarrProxyConfig {
            base_url: url,
            ..RadarrProxyConfig::default()
        })
    {
        movie_sources.push(Arc::new(p));
    }
    if let Some(url) = env_non_empty("RUSTARRR_SKYHOOK_URL")
        && let Ok(p) = SkyHookProvider::new(SkyHookConfig {
            base_url: url,
            ..SkyHookConfig::default()
        })
    {
        let p = Arc::new(p) as Arc<dyn MetadataSource>;
        series_sources.push(Arc::clone(&p));
        anime_sources.push(p);
    }

    if movie_sources.is_empty() && series_sources.is_empty() && anime_sources.is_empty() {
        if env_non_empty("RUSTARRR_META_PROXY").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            let cache = Arc::new(SurrealMetadataCache::new(store.clone()));
            return MetadataRouter::default_proxy(cache).ok();
        }
        return None;
    }

    if !anime_sources.is_empty()
        && !anime_sources.iter().any(|s| s.id() == "anilist")
        && env_non_empty("RUSTARRR_META_PROXY").is_some_and(|v| v.eq_ignore_ascii_case("true"))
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
    Some(MetadataRouter::new(cfg, cache))
}

fn load_subtitle_providers_from_env() -> Vec<Arc<dyn SubtitleProvider>> {
    let mut providers: Vec<Arc<dyn SubtitleProvider>> = Vec::new();
    if let Some(key) = env_non_empty("RUSTARRR_OPENSUBTITLES_API_KEY") {
        let base_url = env_non_empty("RUSTARRR_OPENSUBTITLES_URL")
            .unwrap_or_else(|| "https://api.opensubtitles.com/api/v1".to_owned());
        if let Ok(p) = OpenSubtitlesProvider::new(OpenSubtitlesConfig::new(base_url, key)) {
            providers.push(Arc::new(p));
        }
    }
    if let Some(key) = env_non_empty("RUSTARRR_SUBDL_API_KEY") {
        let base_url = env_non_empty("RUSTARRR_SUBDL_URL")
            .unwrap_or_else(|| "https://api.subdl.com/api/v1/subtitles".to_owned());
        if let Ok(p) = SubdlProvider::new(SubdlConfig::new(base_url, key)) {
            providers.push(Arc::new(p));
        }
    }
    providers
}

fn load_subtitle_translator_from_env() -> Option<LlmTranslator> {
    let base_url = env_non_empty("RUSTARRR_LLM_TRANSLATE_URL")?;
    let api_key = env_non_empty("RUSTARRR_LLM_TRANSLATE_API_KEY")?;
    let model =
        env_non_empty("RUSTARRR_LLM_TRANSLATE_MODEL").unwrap_or_else(|| "gpt-4o-mini".to_owned());
    LlmTranslator::new(LlmTranslatorConfig::new(base_url, api_key, model)).ok()
}

struct EnvDownloadBackend {
    orchestrator: DownloadOrchestrator,
    clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>>,
}

async fn load_downloads_from_env(store: &Store) -> (Option<EnvDownloadBackend>, Vec<HealthIssue>) {
    let output_dir = env_non_empty("RUSTARRR_DOWNLOAD_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rustarrr-downloads"));
    let mut orch = DownloadOrchestrator::new(store.clone(), output_dir.clone());
    let mut clients: HashMap<DomainProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    let mut issues = Vec::new();

    if let Some(rd_token) = env_non_empty("RUSTARRR_REAL_DEBRID_TOKEN") {
        match RealDebridClient::new(RealDebridConfig::new(rd_token, output_dir.clone())) {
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

    if env_non_empty("RUSTARRR_BITTORRENT_ENABLED")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
    {
        let mut bt_cfg = BitTorrentConfig::new(output_dir.clone());
        if let Some(listen) = env_non_empty("RUSTARRR_BITTORRENT_LISTEN_ADDR")
            && let Ok(addr) = listen.parse()
        {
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

    if let Some(qb_url) = env_non_empty("RUSTARRR_QBIT_URL") {
        let user = env_non_empty("RUSTARRR_QBIT_USER").unwrap_or_default();
        let pass = env_non_empty("RUSTARRR_QBIT_PASS").unwrap_or_default();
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
        return (None, issues);
    }
    (
        Some(EnvDownloadBackend {
            orchestrator: orch,
            clients,
        }),
        issues,
    )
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

pub fn shadow_mode_from_env() -> Result<bool, StoreError> {
    match std::env::var_os("RUSTARRR_SHADOW_MODE") {
        None => Ok(false),
        Some(raw) => {
            let text = raw.into_string().map_err(|_| {
                StoreError::InvalidInput("RUSTARRR_SHADOW_MODE must be valid UTF-8".to_owned())
            })?;
            parse_shadow_mode_value(&text)
        }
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
