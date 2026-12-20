pub mod delete;
pub mod error;
pub mod importer;
pub mod jellyfin;
pub mod machine;
pub mod naming;
pub mod probe;

pub use delete::{
    DeleteFailure, DeletePlace, DeleteReport, DownloadClientRegistry, LibraryDeleter,
    MediaServerHandle,
};
pub use error::{ImportError, ImportResult};
pub use importer::{
    FaultAction, FaultHook, FaultPoint, ImportOutcome, ImportRequest, ImportRoots, ImportRunner,
    NoopFaultHook, RecoveryAction, RecoveryResult, crc32_file, stage_path_for,
};
pub use jellyfin::{JellyfinClient, JellyfinConfig, JellyfinUpdateType, SecretString};
pub use machine::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, ImportState, RecoveryObservation,
    TransitionError,
};
pub use naming::{
    MediaNaming, ensure_contained_in_any_root, ensure_contained_within, jellyfin_destination_path,
    jellyfin_relative_path, normalize_extension, prune_empty_ancestors, sanitize_component,
};
pub use probe::{
    ProbeConfig, ProbeOutput, ProbedAudioTrack, ProbedSubtitleTrack, probe_file, probe_file_async,
    probe_reader,
};
pub use rustarrr_domain::{MediaFile, MediaProbeSummary, MediaServer};
