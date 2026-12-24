pub mod bittorrent;
pub mod error;
pub mod http;
pub mod machine;
pub mod orchestrator;
pub mod payload;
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
pub use payload::{
    DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, PayloadExpectation, PayloadRejection, TorrentFileEntry,
    inspect_torrent_bytes, inspect_torrent_files,
};
pub use plays_cache::{
    ActivePlayGuard, EvictionOutcome, PlayEntryRecord, PlayStreamSession, PlaysCacheManager,
};
pub use qbittorrent::{QBitSeedingOutcome, QBitTorrentInfo, QBittorrentClient, QBittorrentConfig};
pub use real_debrid::{
    DEFAULT_REAL_DEBRID_BASE_URL, RdAddTorrentResponse, RdCachedVariantInfo,
    RdInstantAvailabilityResult, RdTorrentFile, RdTorrentInfo, RdTorrentPhase, RdUnrestrictedLink,
    RealDebridClient, RealDebridConfig, classify_rd_info, inspect_rd_files, is_infringing_signal,
    select_video_file_ids,
};
pub use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState,
};
pub use seeding::SeedingPolicy;
