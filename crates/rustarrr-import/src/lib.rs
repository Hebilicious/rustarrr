pub mod delete;
pub mod error;
pub mod importer;
pub mod jellyfin;
pub mod machine;
pub mod naming;
pub mod probe;

pub use delete::{DeleteFailure, DeletePlace, DeleteReport, LibraryDeleter};
pub use error::{ImportError, ImportResult, PackCleanupFailure};
pub use importer::{
    FaultAction, FaultHook, FaultPoint, ImportOutcome, ImportRequest, ImportRoots, ImportRunner,
    NoopFaultHook, PackImportItem, PackImportOutcome, PackImportRequest, RecoveryAction,
    RecoveryResult, crc32_file, discover_importable_media_files, stage_path_for,
};
pub use jellyfin::{JellyfinClient, JellyfinConfig, JellyfinUpdateType, SecretString};
pub use machine::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, ImportState, PackImportEffect,
    PackImportEvent, PackImportMachine, PackImportState, RecoveryObservation, TransitionError,
};
pub use naming::{
    JellyfinProviderId, MediaNaming, ensure_contained_in_any_root, ensure_contained_within,
    find_containing_root, jellyfin_destination_path, jellyfin_destination_path_with_provider_id,
    jellyfin_relative_path, jellyfin_relative_path_with_provider_id, normalize_extension,
    prune_empty_ancestors, sanitize_component,
};
pub use probe::{ProbeConfig, ProbeOutput, probe_file, probe_file_async};
pub use rustarrr_domain::{MediaFile, MediaProbeSummary, MediaServer};
