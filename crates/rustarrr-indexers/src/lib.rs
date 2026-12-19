pub mod backoff;
pub mod builtin;
pub mod cardigann;
pub mod http;
pub mod manager;
pub mod solver;
pub mod torznab;

pub use backoff::{
    AttemptGate, BackoffEvent, BackoffMachine, BackoffPolicy, BackoffState, FailureKind,
    GateDecision,
};
pub use builtin::{
    DEFAULT_KNABEN_API_URL, DEFAULT_SUBSPLEASE_BASE_URL, KnabenConfig, KnabenIndexer,
    SubsPleaseConfig, SubsPleaseIndexer,
};
pub use cardigann::{
    CardigannDefinition, CardigannIndexer, CardigannOptions, DEFAULT_V11_BASE_URL,
    DEFAULT_V12_BASE_URL, DefinitionLoader,
};
pub use http::{
    HttpClient, ResolvedDownload, extract_infohash_from_magnet, is_magnet_uri,
    magnet_from_infohash, merge_cookie_headers, parse_flexible_date, parse_size_bytes, redact_url,
};
pub use manager::{
    Clock, DEFAULT_FEED_SYNC_INTERVAL_SECS, FanoutReport, FeedSyncReport, IndexerManager,
    IndexerOutcome, ManualClock, SystemClock,
};
pub use rustarrr_domain::{Indexer, IndexerQuery, IndexerRelease};
pub use solver::{
    ClearanceEvent, ClearanceSession, ClearanceState, FlareSolverrClient, is_cloudflare_challenge,
};
pub use torznab::{TorznabConfig, TorznabIndexer, parse_torznab_rss};
