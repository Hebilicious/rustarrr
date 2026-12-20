pub mod bittorrent;
pub mod error;
pub mod http;
pub mod machine;
pub mod orchestrator;
pub mod plays_cache;
pub mod qbittorrent;
pub mod real_debrid;
pub mod seeding;

pub use bittorrent::{
    BitTorrentClient, BitTorrentConfig, BitTorrentSnapshot, SeedingEnforcementResult,
    SequentialFileStream,
};
pub use error::{DownloadError, DownloadFailureCause, DownloadResult};
pub use http::SecretString;
pub use machine::{DownloadMachine, MachineEffect, OrchestratorEvent, OrchestratorState};
pub use orchestrator::{DownloadOrchestrator, DownloadSnapshot, StartDownloadSpec};
pub use plays_cache::{
    ActivePlayGuard, EvictionOutcome, PlayEntryRecord, PlayStreamSession, PlaysCacheManager,
};
pub use qbittorrent::{QBitSeedingOutcome, QBitTorrentInfo, QBittorrentClient, QBittorrentConfig};
pub use real_debrid::{
    DEFAULT_REAL_DEBRID_BASE_URL, RdAddTorrentResponse, RdTorrentFile, RdTorrentInfo,
    RdTorrentPhase, RdUnrestrictedLink, RealDebridClient, RealDebridConfig, classify_rd_info,
    is_infringing_signal, select_video_file_ids,
};
pub use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState,
};
pub use seeding::SeedingPolicy;
