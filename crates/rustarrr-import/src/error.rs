use std::path::PathBuf;

use rustarrr_domain::ExtensionError;
use rustarrr_store::StoreError;
use thiserror::Error;

use crate::delete::DeleteReport;
use crate::importer::ImportOutcome;
use crate::machine::{PackImportMachine, TransitionError};

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("path `{path}` escapes configured roots")]
    PathContainment { path: PathBuf },

    #[error("destination `{path}` already exists")]
    DestinationExists { path: PathBuf },

    #[error("filesystem for `{path}` does not support atomic no-clobber publication")]
    NoClobberUnsupported { path: PathBuf },

    #[error("media probe failed: {0}")]
    Probe(String),

    #[error(
        "crc32 verification failed: expected {expected:#010x} ({expected_size} bytes), got {actual:#010x} ({actual_size} bytes)"
    )]
    ChecksumMismatch {
        expected: u32,
        actual: u32,
        expected_size: u64,
        actual_size: u64,
    },

    #[error("hardlink failed across devices from `{source_path}` to `{stage_path}`")]
    CrossDeviceHardlink {
        source_path: PathBuf,
        stage_path: PathBuf,
    },

    #[error("invalid import state transition: {0}")]
    Transition(#[from] TransitionError),

    #[error("injected fault at `{stage}`")]
    FaultInjected { stage: &'static str },

    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("extension error: {0}")]
    Extension(#[from] ExtensionError),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("partial delete failure ({count} place(s) failed); database records preserved for retry", count = report.failures.len())]
    PartialDelete { report: Box<DeleteReport> },

    #[error("pack import failed at item `{failed_job_id}` after committing {committed_count} item(s): {source}", committed_count = committed.len())]
    PackItemFailed {
        failed_job_id: String,
        failed_source_path: PathBuf,
        committed: Vec<ImportOutcome>,
        #[source]
        source: Box<ImportError>,
    },

    #[error("pack source cleanup failed after committing {committed_count} item(s) with {remaining_count} source file(s) remaining: {message}", committed_count = failure.committed.len(), remaining_count = failure.remaining_source_files.len(), message = failure.message)]
    PackCleanupFailed { failure: Box<PackCleanupFailure> },
}

#[derive(Debug)]
pub struct PackCleanupFailure {
    pub(crate) source_dir: PathBuf,
    pub(crate) committed: Vec<ImportOutcome>,
    pub(crate) removed_source_files: Vec<PathBuf>,
    pub(crate) remaining_source_files: Vec<PathBuf>,
    pub(crate) pruned_source_dirs: Vec<PathBuf>,
    pub(crate) rescanned_directories: Vec<PathBuf>,
    pub(crate) jellyfin_sync_warnings: Vec<String>,
    pub(crate) message: String,
    pub(crate) retry_machine: Option<PackImportMachine>,
}

impl PackCleanupFailure {
    pub fn source_dir(&self) -> &std::path::Path {
        &self.source_dir
    }

    pub fn committed(&self) -> &[ImportOutcome] {
        &self.committed
    }

    pub fn removed_source_files(&self) -> &[PathBuf] {
        &self.removed_source_files
    }

    pub fn remaining_source_files(&self) -> &[PathBuf] {
        &self.remaining_source_files
    }

    pub fn pruned_source_dirs(&self) -> &[PathBuf] {
        &self.pruned_source_dirs
    }

    pub fn rescanned_directories(&self) -> &[PathBuf] {
        &self.rescanned_directories
    }

    pub fn jellyfin_sync_warnings(&self) -> &[String] {
        &self.jellyfin_sync_warnings
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn can_retry_source_cleanup(&self) -> bool {
        self.retry_machine.is_some()
    }
}

pub type ImportResult<T> = Result<T, ImportError>;
