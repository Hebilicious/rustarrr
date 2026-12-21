use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rustarrr_domain::{
    ExtensionError, ExternalIds, MediaKind, MetadataMatch, MetadataQuery, MetadataSource,
    ParsedRelease, TitleMetadata,
};
use serde::{Deserialize, Serialize};

use crate::aired_guard::{
    AiredGuardDecision, EpisodeListCompleteness, evaluate_aired_guard,
    infer_episode_list_completeness,
};
use crate::anime::{
    AnimeEpisodeMap, CanonFillerMap, FribbClient, FribbEntry, FribbIndex, XemClient, XemMapping,
};
use crate::cache::{CachedValue, MetadataCache};
use crate::providers::{AniListProvider, RadarrProxyProvider, SkyHookProvider};

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheTtls {
    pub search: Duration,
    pub title: Duration,
    pub mapping: Duration,
}

impl Default for CacheTtls {
    fn default() -> Self {
        Self {
            search: Duration::from_secs(60 * 60),
            title: Duration::from_secs(12 * 60 * 60),
            mapping: Duration::from_secs(24 * 60 * 60),
        }
    }
}

#[derive(Clone)]
pub struct MetadataRouterConfig {
    pub id: String,
    pub movie_sources: Vec<Arc<dyn MetadataSource>>,
    pub series_sources: Vec<Arc<dyn MetadataSource>>,
    pub anime_sources: Vec<Arc<dyn MetadataSource>>,
    pub fribb_client: Option<FribbClient>,
    pub xem_client: Option<XemClient>,
    pub ttls: CacheTtls,
}

impl std::fmt::Debug for MetadataRouterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let movie_ids: Vec<&str> = self.movie_sources.iter().map(|s| s.id()).collect();
        let series_ids: Vec<&str> = self.series_sources.iter().map(|s| s.id()).collect();
        let anime_ids: Vec<&str> = self.anime_sources.iter().map(|s| s.id()).collect();
        f.debug_struct("MetadataRouterConfig")
            .field("id", &self.id)
            .field("movie_sources", &movie_ids)
            .field("series_sources", &series_ids)
            .field("anime_sources", &anime_ids)
            .field("has_fribb", &self.fribb_client.is_some())
            .field("has_xem", &self.xem_client.is_some())
            .field("ttls", &self.ttls)
            .finish()
    }
}

impl MetadataRouterConfig {
    pub fn empty() -> Self {
        Self {
            id: "metadata-router".to_owned(),
            movie_sources: Vec::new(),
            series_sources: Vec::new(),
            anime_sources: Vec::new(),
            fribb_client: None,
            xem_client: None,
            ttls: CacheTtls::default(),
        }
    }

    pub fn default_proxy() -> Result<Self, ExtensionError> {
        let radarr = Arc::new(RadarrProxyProvider::default_provider()?);
        let skyhook = Arc::new(SkyHookProvider::default_provider()?);
        let anilist = Arc::new(AniListProvider::default_provider()?);
        Ok(Self {
            id: "metadata-router".to_owned(),
            movie_sources: vec![radarr],
            series_sources: vec![Arc::clone(&skyhook) as Arc<dyn MetadataSource>],
            anime_sources: vec![anilist, skyhook],
            fribb_client: Some(FribbClient::default_client()?),
            xem_client: Some(XemClient::default_client()?),
            ttls: CacheTtls::default(),
        })
    }

    pub fn with_sources_for(
        mut self,
        kind: MediaKind,
        sources: Vec<Arc<dyn MetadataSource>>,
    ) -> Self {
        match kind {
            MediaKind::Movie => self.movie_sources = sources,
            MediaKind::Series => self.series_sources = sources,
            MediaKind::Anime => self.anime_sources = sources,
        }
        self
    }

    pub fn with_fribb(mut self, client: FribbClient) -> Self {
        self.fribb_client = Some(client);
        self
    }

    pub fn with_xem(mut self, client: XemClient) -> Self {
        self.xem_client = Some(client);
        self
    }

    pub fn with_ttls(mut self, ttls: CacheTtls) -> Self {
        self.ttls = ttls;
        self
    }

    pub fn sources_for(&self, kind: MediaKind) -> &[Arc<dyn MetadataSource>] {
        match kind {
            MediaKind::Movie => &self.movie_sources,
            MediaKind::Series => &self.series_sources,
            MediaKind::Anime => &self.anime_sources,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedAnimeMetadata {
    pub title: TitleMetadata,
    pub episode_map: AnimeEpisodeMap,
    pub episodes_complete: bool,
    pub xem: Option<XemMapping>,
    pub fribb_cours: Vec<FribbEntry>,
}

pub struct MetadataRouter {
    config: MetadataRouterConfig,
    cache: Arc<dyn MetadataCache>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for MetadataRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetadataRouter")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl MetadataRouter {
    pub fn new(config: MetadataRouterConfig, cache: Arc<dyn MetadataCache>) -> Self {
        Self {
            config,
            cache,
            clock: Arc::new(SystemClock),
        }
    }

    pub fn default_proxy(cache: Arc<dyn MetadataCache>) -> Result<Self, ExtensionError> {
        Ok(Self::new(MetadataRouterConfig::default_proxy()?, cache))
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub async fn purge_expired_cache(&self) -> Result<u64, ExtensionError> {
        self.cache.purge_expired(self.clock.now()).await
    }

    pub async fn fetch_fribb_index(&self) -> Result<FribbIndex, ExtensionError> {
        let client =
            self.config
                .fribb_client
                .as_ref()
                .ok_or_else(|| ExtensionError::Unavailable {
                    message: "fribb client is not configured".to_owned(),
                })?;
        client
            .fetch_cached(
                self.cache.as_ref(),
                self.clock.now(),
                self.config.ttls.mapping,
            )
            .await
    }

    pub async fn fetch_xem_mapping(
        &self,
        origin: &str,
        origin_id: u64,
    ) -> Result<XemMapping, ExtensionError> {
        let client =
            self.config
                .xem_client
                .as_ref()
                .ok_or_else(|| ExtensionError::Unavailable {
                    message: "xem client is not configured".to_owned(),
                })?;
        client
            .fetch_cached(
                origin,
                origin_id,
                self.cache.as_ref(),
                self.clock.now(),
                self.config.ttls.mapping,
            )
            .await
    }

    pub async fn fetch_anime_resolved(
        &self,
        ids: &ExternalIds,
        canon_filler: Option<&CanonFillerMap>,
    ) -> Result<ResolvedAnimeMetadata, ExtensionError> {
        let fribb_index = if self.config.fribb_client.is_some() {
            self.fetch_fribb_index().await.ok()
        } else {
            None
        };

        let lookup_ids = fribb_index
            .as_ref()
            .map(|idx| idx.enrich_external_ids(ids))
            .unwrap_or_else(|| ids.clone());

        let mut title = self.fetch_title(&lookup_ids, MediaKind::Anime).await?;
        let is_cour_scoped = title.external_ids.tvdb.is_none()
            && title.external_ids.tmdb.is_none()
            && (title.external_ids.anilist.is_some()
                || title.external_ids.anidb.is_some()
                || title.external_ids.mal.is_some());
        title.external_ids = merge_external_ids(&title.external_ids, &lookup_ids);
        if let Some(ref idx) = fribb_index {
            title.external_ids = idx.enrich_external_ids(&title.external_ids);
        }

        let fribb_cours = match (&fribb_index, title.external_ids.tvdb) {
            (Some(idx), Some(tvdb_id)) => idx.cours_for_tvdb(tvdb_id),
            (Some(idx), None) => idx
                .find_by_ids(&title.external_ids)
                .into_iter()
                .cloned()
                .collect(),
            (None, _) => Vec::new(),
        };

        let xem = if self.config.xem_client.is_some() {
            if let Some(tvdb_id) = title.external_ids.tvdb {
                self.fetch_xem_mapping("tvdb", tvdb_id).await.ok()
            } else if let Some(anidb_id) = title.external_ids.anidb {
                self.fetch_xem_mapping("anidb", anidb_id).await.ok()
            } else {
                None
            }
        } else {
            None
        };

        let episode_map = if is_cour_scoped {
            let active_cour = fribb_cours
                .iter()
                .find(|c| {
                    title
                        .external_ids
                        .anilist
                        .is_some_and(|id| c.anilist_id == Some(id))
                        || title
                            .external_ids
                            .anidb
                            .is_some_and(|id| c.anidb_id == Some(id))
                        || title
                            .external_ids
                            .mal
                            .is_some_and(|id| c.mal_id == Some(id))
                })
                .cloned()
                .unwrap_or_else(|| FribbEntry {
                    tvdb_id: title.external_ids.tvdb,
                    themoviedb_id: title.external_ids.tmdb,
                    imdb_id: title.external_ids.imdb.iter().cloned().collect(),
                    anidb_id: title.external_ids.anidb,
                    anilist_id: title.external_ids.anilist,
                    mal_id: title.external_ids.mal,
                    ..FribbEntry::default()
                });
            let map = AnimeEpisodeMap::build_for_cour(
                &title.episodes,
                &active_cour,
                xem.as_ref(),
                canon_filler,
            );
            if canon_filler.is_some() {
                for ep in &mut title.episodes {
                    if ep.season_number == 0 {
                        if let Some(mapped) = map.tvdb_episode(0, ep.episode_number) {
                            ep.canon_status = mapped.canon_status;
                        }
                    } else if let Some(mapped) = map
                        .regular_episodes()
                        .find(|m| m.cour_episode == Some(ep.episode_number))
                    {
                        ep.canon_status = mapped.canon_status;
                    }
                }
            }
            map
        } else {
            if let Some(cf) = canon_filler {
                cf.apply_to_title(&mut title);
            }
            AnimeEpisodeMap::build(&title.episodes, xem.as_ref(), &fribb_cours, canon_filler)
        };
        let episodes_complete = infer_episode_list_completeness(&episode_map, &title)
            == EpisodeListCompleteness::Complete;

        Ok(ResolvedAnimeMetadata {
            title,
            episode_map,
            episodes_complete,
            xem,
            fribb_cours,
        })
    }

    pub fn evaluate_aired_guard(
        &self,
        release: &ParsedRelease,
        title: &TitleMetadata,
        anime_map: Option<&AnimeEpisodeMap>,
    ) -> AiredGuardDecision {
        evaluate_aired_guard(release, title, anime_map, self.clock.now())
    }

    async fn read_cached_json<T: serde::de::DeserializeOwned>(
        &self,
        namespace: &str,
        key: &str,
    ) -> Result<Option<T>, ExtensionError> {
        let now = self.clock.now();
        if let Some(cached) = self.cache.get(namespace, key).await?
            && !cached.is_expired(now)
            && let Ok(value) = serde_json::from_str::<T>(&cached.payload)
        {
            return Ok(Some(value));
        }
        Ok(None)
    }

    async fn write_cached_json<T: Serialize>(
        &self,
        namespace: &str,
        key: &str,
        value: &T,
        ttl: Duration,
    ) -> Result<(), ExtensionError> {
        let now = self.clock.now();
        let payload = serde_json::to_string(value).map_err(|err| ExtensionError::Internal {
            message: format!("failed to serialize cached metadata: {err}"),
        })?;
        let chrono_ttl = ChronoDuration::from_std(ttl).unwrap_or_else(|_| ChronoDuration::hours(1));
        self.cache
            .put(
                namespace,
                key,
                CachedValue {
                    payload,
                    cached_at: now,
                    expires_at: now + chrono_ttl,
                },
            )
            .await
    }

    async fn search_chain(
        &self,
        sources: &[Arc<dyn MetadataSource>],
        query: &MetadataQuery,
        kind_label: &str,
    ) -> Result<Vec<MetadataMatch>, ExtensionError> {
        if sources.is_empty() {
            return Err(ExtensionError::Unavailable {
                message: format!("no metadata sources configured for {kind_label}"),
            });
        }
        let mut last_err = None;
        let mut had_empty_ok = false;
        for source in sources {
            match source.search(query).await {
                Ok(results) if !results.is_empty() => return Ok(results),
                Ok(_) => {
                    had_empty_ok = true;
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
        if had_empty_ok {
            return Ok(Vec::new());
        }
        Err(last_err.unwrap_or_else(|| ExtensionError::Unavailable {
            message: format!("all metadata sources failed for {kind_label}"),
        }))
    }

    async fn fetch_chain(
        &self,
        sources: &[Arc<dyn MetadataSource>],
        ids: &ExternalIds,
        kind: MediaKind,
    ) -> Result<(TitleMetadata, bool), ExtensionError> {
        if sources.is_empty() {
            return Err(ExtensionError::Unavailable {
                message: format!(
                    "no metadata sources configured for {}",
                    media_kind_key(kind)
                ),
            });
        }
        let mut last_err = None;
        for (idx, source) in sources.iter().enumerate() {
            match source.fetch_title(ids, kind).await {
                Ok(title) => return Ok((title, idx == 0)),
                Err(err) => {
                    last_err = Some(err);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| ExtensionError::Unavailable {
            message: format!("all metadata sources failed for {}", media_kind_key(kind)),
        }))
    }
}

#[async_trait]
impl MetadataSource for MetadataRouter {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        let cache_key = search_cache_key(query);
        if let Some(cached) = self
            .read_cached_json::<Vec<MetadataMatch>>("search", &cache_key)
            .await?
        {
            return Ok(cached);
        }

        let results = match query.kind {
            Some(kind) => {
                self.search_chain(self.config.sources_for(kind), query, media_kind_key(kind))
                    .await?
            }
            None => {
                let mut combined = Vec::new();
                let mut tried_ids = HashSet::new();
                let mut any_success = false;
                let mut last_err = None;

                for kind in [MediaKind::Movie, MediaKind::Series, MediaKind::Anime] {
                    let sources: Vec<Arc<dyn MetadataSource>> = self
                        .config
                        .sources_for(kind)
                        .iter()
                        .filter(|s| tried_ids.insert((kind, s.id().to_owned())))
                        .cloned()
                        .collect();
                    if sources.is_empty() {
                        continue;
                    }
                    let scoped = MetadataQuery {
                        text: query.text.clone(),
                        kind: Some(kind),
                        year: query.year,
                    };
                    match self
                        .search_chain(&sources, &scoped, media_kind_key(kind))
                        .await
                    {
                        Ok(matches) => {
                            any_success = true;
                            combined.extend(matches);
                        }
                        Err(err) => last_err = Some(err),
                    }
                }

                if !any_success {
                    return Err(last_err.unwrap_or_else(|| ExtensionError::Unavailable {
                        message: "no metadata sources configured".to_owned(),
                    }));
                }
                combined
            }
        };

        self.write_cached_json("search", &cache_key, &results, self.config.ttls.search)
            .await?;
        Ok(results)
    }

    async fn fetch_title(
        &self,
        ids: &ExternalIds,
        kind: MediaKind,
    ) -> Result<TitleMetadata, ExtensionError> {
        let lookup_keys = title_cache_keys(ids, kind);
        if lookup_keys.is_empty() {
            return Err(ExtensionError::InvalidInput {
                message: "fetch_title requires at least one external id".to_owned(),
            });
        }

        for key in &lookup_keys {
            if let Some(cached) = self.read_cached_json::<TitleMetadata>("title", key).await? {
                return Ok(cached);
            }
        }

        let (title, is_primary_source) = self
            .fetch_chain(self.config.sources_for(kind), ids, kind)
            .await?;

        let mut store_keys = if kind == MediaKind::Anime {
            if is_primary_source {
                anime_store_cache_keys(ids, &title.external_ids)
            } else {
                show_cache_keys(&title.external_ids, "anime")
            }
        } else {
            let mut keys = title_cache_keys(&title.external_ids, kind);
            for key in lookup_keys {
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
            keys
        };
        store_keys.sort();
        store_keys.dedup();
        for key in store_keys {
            self.write_cached_json("title", &key, &title, self.config.ttls.title)
                .await?;
        }

        Ok(title)
    }
}

fn media_kind_key(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Movie => "movie",
        MediaKind::Series => "series",
        MediaKind::Anime => "anime",
    }
}

fn search_cache_key(query: &MetadataQuery) -> String {
    let kind = query.kind.map(media_kind_key).unwrap_or("any");
    let text = query.text.trim().to_ascii_lowercase();
    let year = query
        .year
        .map(|y| y.to_string())
        .unwrap_or_else(|| "-".to_owned());
    format!("{kind}:{year}:{text}")
}

fn cour_cache_keys(ids: &ExternalIds) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(id) = ids.anilist {
        keys.push(format!("anime:anilist:{id}"));
    }
    if let Some(id) = ids.anidb {
        keys.push(format!("anime:anidb:{id}"));
    }
    if let Some(id) = ids.mal {
        keys.push(format!("anime:mal:{id}"));
    }
    keys
}

fn show_cache_keys(ids: &ExternalIds, prefix: &str) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(id) = ids.tvdb {
        keys.push(format!("{prefix}:tvdb:{id}"));
    }
    if let Some(id) = ids.tmdb {
        keys.push(format!("{prefix}:tmdb:{id}"));
    }
    if let Some(imdb) = ids.imdb.as_deref().filter(|s| !s.trim().is_empty()) {
        keys.push(format!(
            "{prefix}:imdb:{}",
            imdb.trim().to_ascii_lowercase()
        ));
    }
    keys
}

fn title_cache_keys(ids: &ExternalIds, kind: MediaKind) -> Vec<String> {
    let prefix = media_kind_key(kind);
    if kind == MediaKind::Anime {
        let cour_keys = cour_cache_keys(ids);
        if !cour_keys.is_empty() {
            return cour_keys;
        }
        return show_cache_keys(ids, prefix);
    }
    let mut keys = show_cache_keys(ids, prefix);
    if let Some(id) = ids.anidb {
        keys.push(format!("{prefix}:anidb:{id}"));
    }
    if let Some(id) = ids.anilist {
        keys.push(format!("{prefix}:anilist:{id}"));
    }
    if let Some(id) = ids.mal {
        keys.push(format!("{prefix}:mal:{id}"));
    }
    keys
}

fn anime_store_cache_keys(requested: &ExternalIds, fetched: &ExternalIds) -> Vec<String> {
    let requested_cour = cour_cache_keys(requested);
    if !requested_cour.is_empty() {
        let mut keys = requested_cour;
        for key in cour_cache_keys(fetched) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        return keys;
    }
    let mut keys = show_cache_keys(requested, "anime");
    for key in show_cache_keys(fetched, "anime") {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

fn merge_external_ids(primary: &ExternalIds, fallback: &ExternalIds) -> ExternalIds {
    ExternalIds {
        tmdb: primary.tmdb.or(fallback.tmdb),
        imdb: primary.imdb.clone().or_else(|| fallback.imdb.clone()),
        tvdb: primary.tvdb.or(fallback.tvdb),
        anidb: primary.anidb.or(fallback.anidb),
        anilist: primary.anilist.or(fallback.anilist),
        mal: primary.mal.or(fallback.mal),
        jellyfin: primary
            .jellyfin
            .clone()
            .or_else(|| fallback.jellyfin.clone()),
    }
}
