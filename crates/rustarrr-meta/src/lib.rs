pub mod aired_guard;
pub mod anime;
pub mod cache;
pub mod http;
pub mod providers;
pub mod router;
pub mod secret;

pub use aired_guard::{
    AiredGuardDecision, AiredGuardRejection, EpisodeListCompleteness, evaluate_aired_guard,
    evaluate_aired_guard_with_completeness, infer_episode_list_completeness,
};
pub use anime::{
    AnimeEpisodeMap, CanonFillerMap, CourEpisodeRef, CourId, DEFAULT_FRIBB_URL,
    DEFAULT_XEM_BASE_URL, FribbClient, FribbEntry, FribbEpisodeOffset, FribbIndex, FribbSeasonRef,
    MappedEpisode, ResolvedReleaseEpisodes, UnmatchedEpisodeRef, XemClient, XemCoordinate,
    XemMapping, XemRow,
};
pub use cache::{CachedValue, InMemoryMetadataCache, MetadataCache, SurrealMetadataCache};
pub use http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url};
pub use providers::{
    AniDbConfig, AniDbProvider, AniListConfig, AniListProvider, MalConfig, MalProvider,
    RadarrProxyConfig, RadarrProxyProvider, SkyHookConfig, SkyHookProvider, TmdbAuth, TmdbConfig,
    TmdbProvider, TvdbConfig, TvdbProvider,
};
pub use router::{
    CacheTtls, Clock, MetadataRouter, MetadataRouterConfig, ResolvedAnimeMetadata, SystemClock,
};
pub use rustarrr_domain::{MetadataMatch, MetadataQuery, MetadataSource, TitleMetadata};
pub use secret::{SecretString, redact_secrets};
