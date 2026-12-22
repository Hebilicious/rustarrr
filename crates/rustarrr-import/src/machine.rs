use chrono::{DateTime, Utc};
use rustarrr_store::{ImportJournalMode, ImportJournalRecord, ImportJournalState, MediaTarget};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum ImportMode {
    #[default]
    MoveAndRemove,
    Hardlink {
        allow_copy_fallback: bool,
    },
}

impl ImportMode {
    pub fn to_journal_mode(self) -> ImportJournalMode {
        match self {
            Self::MoveAndRemove => ImportJournalMode::MoveAndRemove,
            Self::Hardlink {
                allow_copy_fallback: false,
            } => ImportJournalMode::Hardlink,
            Self::Hardlink {
                allow_copy_fallback: true,
            } => ImportJournalMode::HardlinkOrCopy,
        }
    }

    pub fn from_journal_mode(mode: ImportJournalMode) -> Self {
        match mode {
            ImportJournalMode::MoveAndRemove => Self::MoveAndRemove,
            ImportJournalMode::Hardlink => Self::Hardlink {
                allow_copy_fallback: false,
            },
            ImportJournalMode::HardlinkOrCopy => Self::Hardlink {
                allow_copy_fallback: true,
            },
        }
    }

    pub fn removes_source(self) -> bool {
        matches!(self, Self::MoveAndRemove)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportState {
    Planned,
    Staging {
        source_size_bytes: u64,
        source_crc32: u32,
    },
    Verifying {
        source_size_bytes: u64,
        source_crc32: u32,
    },
    Committing {
        source_size_bytes: u64,
        source_crc32: u32,
        staged_crc32: u32,
    },
    Aborting {
        reason: String,
    },
    RollingBack {
        reason: String,
    },
    Committed {
        size_bytes: u64,
        crc32: u32,
    },
    Failed {
        reason: String,
    },
    RolledBack {
        reason: String,
    },
}

impl ImportState {
    pub fn journal_state(&self) -> ImportJournalState {
        match self {
            Self::Planned => ImportJournalState::Planned,
            Self::Staging { .. } => ImportJournalState::Staging,
            Self::Verifying { .. } => ImportJournalState::Verifying,
            Self::Committing { .. } => ImportJournalState::Committing,
            Self::Aborting { .. } => ImportJournalState::Aborting,
            Self::RollingBack { .. } => ImportJournalState::RollingBack,
            Self::Committed { .. } => ImportJournalState::Committed,
            Self::Failed { .. } => ImportJournalState::Failed,
            Self::RolledBack { .. } => ImportJournalState::RolledBack,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Committed { .. } | Self::Failed { .. } | Self::RolledBack { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryObservation {
    pub stage_exists: bool,
    pub dest_exists: bool,
    pub dest_verified_this_job: bool,
    pub db_committed_this_job: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEvent {
    BeginStaging {
        source_size_bytes: u64,
        source_crc32: u32,
    },
    Staged,
    Verified {
        staged_size_bytes: u64,
        staged_crc32: u32,
    },
    Committed,
    CleanupComplete,
    StepFailed {
        reason: String,
        stage_owned: bool,
    },
    Recover(RecoveryObservation),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportEffect {
    PersistJournal,
    ResumeDbCommitAndCleanup,
    CleanupStageFile,
    CleanupSourceIfMove,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("event `{event}` is not valid in import state `{state}`")]
pub struct TransitionError {
    pub state: &'static str,
    pub event: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportMachine {
    pub job_id: String,
    pub target: MediaTarget,
    pub download_id: Option<String>,
    pub media_file_id: String,
    pub source_path: String,
    pub stage_path: String,
    pub dest_path: String,
    pub mode: ImportMode,
    pub required_subtitle_languages: Vec<String>,
    pub state: ImportState,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ImportMachine {
    #[allow(clippy::too_many_arguments)]
    pub fn planned(
        job_id: String,
        target: MediaTarget,
        download_id: Option<String>,
        media_file_id: String,
        source_path: String,
        stage_path: String,
        dest_path: String,
        mode: ImportMode,
        required_subtitle_languages: Vec<String>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            job_id,
            target,
            download_id,
            media_file_id,
            source_path,
            stage_path,
            dest_path,
            mode,
            required_subtitle_languages,
            state: ImportState::Planned,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn from_journal(record: ImportJournalRecord) -> Self {
        let state = match record.state {
            ImportJournalState::Planned => ImportState::Planned,
            ImportJournalState::Staging => ImportState::Staging {
                source_size_bytes: record.source_size_bytes.unwrap_or(0),
                source_crc32: record.source_crc32.unwrap_or(0),
            },
            ImportJournalState::Verifying => ImportState::Verifying {
                source_size_bytes: record.source_size_bytes.unwrap_or(0),
                source_crc32: record.source_crc32.unwrap_or(0),
            },
            ImportJournalState::Committing => ImportState::Committing {
                source_size_bytes: record.source_size_bytes.unwrap_or(0),
                source_crc32: record.source_crc32.unwrap_or(0),
                staged_crc32: record.staged_crc32.or(record.source_crc32).unwrap_or(0),
            },
            ImportJournalState::Aborting => ImportState::Aborting {
                reason: record.error.unwrap_or_else(|| "import failed".to_owned()),
            },
            ImportJournalState::RollingBack => ImportState::RollingBack {
                reason: record
                    .error
                    .unwrap_or_else(|| "rolled back after interruption".to_owned()),
            },
            ImportJournalState::Committed => ImportState::Committed {
                size_bytes: record.source_size_bytes.unwrap_or(0),
                crc32: record.staged_crc32.or(record.source_crc32).unwrap_or(0),
            },
            ImportJournalState::Failed => ImportState::Failed {
                reason: record.error.unwrap_or_else(|| "import failed".to_owned()),
            },
            ImportJournalState::RolledBack => ImportState::RolledBack {
                reason: record
                    .error
                    .unwrap_or_else(|| "rolled back after interruption".to_owned()),
            },
        };
        Self {
            job_id: record.id,
            target: record.target,
            download_id: record.download_id,
            media_file_id: record.media_file_id,
            source_path: record.source_path,
            stage_path: record.stage_path,
            dest_path: record.dest_path,
            mode: ImportMode::from_journal_mode(record.mode),
            required_subtitle_languages: record.required_subtitle_languages,
            state,
            created_at: record.created_at,
            updated_at: record.updated_at,
        }
    }

    pub fn to_journal(&self) -> ImportJournalRecord {
        let (source_size_bytes, source_crc32, staged_crc32, error) = match &self.state {
            ImportState::Planned => (None, None, None, None),
            ImportState::Staging {
                source_size_bytes,
                source_crc32,
            }
            | ImportState::Verifying {
                source_size_bytes,
                source_crc32,
            } => (Some(*source_size_bytes), Some(*source_crc32), None, None),
            ImportState::Committing {
                source_size_bytes,
                source_crc32,
                staged_crc32,
            } => (
                Some(*source_size_bytes),
                Some(*source_crc32),
                Some(*staged_crc32),
                None,
            ),
            ImportState::Committed { size_bytes, crc32 } => {
                (Some(*size_bytes), Some(*crc32), Some(*crc32), None)
            }
            ImportState::Aborting { reason }
            | ImportState::RollingBack { reason }
            | ImportState::Failed { reason }
            | ImportState::RolledBack { reason } => (None, None, None, Some(reason.clone())),
        };

        ImportJournalRecord {
            id: self.job_id.clone(),
            state: self.state.journal_state(),
            target: self.target.clone(),
            download_id: self.download_id.clone(),
            media_file_id: self.media_file_id.clone(),
            source_path: self.source_path.clone(),
            stage_path: self.stage_path.clone(),
            dest_path: self.dest_path.clone(),
            mode: self.mode.to_journal_mode(),
            source_size_bytes,
            source_crc32,
            staged_crc32,
            required_subtitle_languages: self.required_subtitle_languages.clone(),
            error,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    pub fn transition(
        &mut self,
        event: ImportEvent,
        now: DateTime<Utc>,
    ) -> Result<Vec<ImportEffect>, TransitionError> {
        let state_label = state_name(&self.state);
        let event_label = event_name(&event);

        match (&self.state, event) {
            (
                ImportState::Planned,
                ImportEvent::BeginStaging {
                    source_size_bytes,
                    source_crc32,
                },
            ) => {
                self.state = ImportState::Staging {
                    source_size_bytes,
                    source_crc32,
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (
                ImportState::Staging {
                    source_size_bytes,
                    source_crc32,
                },
                ImportEvent::Staged,
            ) => {
                self.state = ImportState::Verifying {
                    source_size_bytes: *source_size_bytes,
                    source_crc32: *source_crc32,
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (
                ImportState::Verifying {
                    source_size_bytes,
                    source_crc32,
                },
                ImportEvent::Verified {
                    staged_size_bytes,
                    staged_crc32,
                },
            ) => {
                let expected_size = *source_size_bytes;
                let expected_crc = *source_crc32;
                self.updated_at = now;
                if staged_size_bytes == expected_size && staged_crc32 == expected_crc {
                    self.state = ImportState::Committing {
                        source_size_bytes: expected_size,
                        source_crc32: expected_crc,
                        staged_crc32,
                    };
                    Ok(vec![ImportEffect::PersistJournal])
                } else {
                    self.state = ImportState::Aborting {
                        reason: format!(
                            "crc32/size mismatch: expected {expected_crc:#010x} ({expected_size} B), got {staged_crc32:#010x} ({staged_size_bytes} B)"
                        ),
                    };
                    Ok(vec![
                        ImportEffect::PersistJournal,
                        ImportEffect::CleanupStageFile,
                    ])
                }
            }
            (
                ImportState::Committing {
                    source_size_bytes,
                    staged_crc32,
                    ..
                },
                ImportEvent::Committed,
            ) => {
                self.state = ImportState::Committed {
                    size_bytes: *source_size_bytes,
                    crc32: *staged_crc32,
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (ImportState::Aborting { reason }, ImportEvent::CleanupComplete) => {
                self.state = ImportState::Failed {
                    reason: reason.clone(),
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (ImportState::RollingBack { reason }, ImportEvent::CleanupComplete) => {
                self.state = ImportState::RolledBack {
                    reason: reason.clone(),
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (ImportState::Planned, ImportEvent::StepFailed { reason, .. }) => {
                self.state = ImportState::Failed { reason };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (
                ImportState::Staging { .. }
                | ImportState::Verifying { .. }
                | ImportState::Committing { .. },
                ImportEvent::StepFailed {
                    reason,
                    stage_owned,
                },
            ) => {
                self.updated_at = now;
                if stage_owned {
                    self.state = ImportState::Aborting { reason };
                    Ok(vec![
                        ImportEffect::PersistJournal,
                        ImportEffect::CleanupStageFile,
                    ])
                } else {
                    self.state = ImportState::Failed { reason };
                    Ok(vec![ImportEffect::PersistJournal])
                }
            }
            (ImportState::Planned, ImportEvent::Recover(_)) => {
                self.state = ImportState::RolledBack {
                    reason: format!("rolled back interrupted import from {state_label}"),
                };
                self.updated_at = now;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (
                ImportState::Staging { .. } | ImportState::Verifying { .. },
                ImportEvent::Recover(obs),
            ) => {
                let reason = format!("rolled back interrupted import from {state_label}");
                self.updated_at = now;
                if obs.stage_exists {
                    self.state = ImportState::RollingBack { reason };
                    Ok(vec![
                        ImportEffect::PersistJournal,
                        ImportEffect::CleanupStageFile,
                    ])
                } else {
                    self.state = ImportState::RolledBack { reason };
                    Ok(vec![ImportEffect::PersistJournal])
                }
            }
            (
                ImportState::Committing {
                    source_size_bytes,
                    staged_crc32,
                    ..
                },
                ImportEvent::Recover(obs),
            ) => {
                let size_bytes = *source_size_bytes;
                let crc32 = *staged_crc32;
                self.updated_at = now;
                if obs.db_committed_this_job && obs.dest_verified_this_job {
                    self.state = ImportState::Committed { size_bytes, crc32 };
                    let mut effects = Vec::new();
                    if obs.stage_exists {
                        effects.push(ImportEffect::CleanupStageFile);
                    }
                    if self.mode.removes_source() {
                        effects.push(ImportEffect::CleanupSourceIfMove);
                    }
                    effects.push(ImportEffect::PersistJournal);
                    Ok(effects)
                } else if obs.db_committed_this_job && !obs.dest_verified_this_job {
                    let reason = "committed record disagrees with destination file during recovery"
                        .to_owned();
                    if obs.stage_exists {
                        self.state = ImportState::Aborting { reason };
                        Ok(vec![
                            ImportEffect::PersistJournal,
                            ImportEffect::CleanupStageFile,
                        ])
                    } else {
                        self.state = ImportState::Failed { reason };
                        Ok(vec![ImportEffect::PersistJournal])
                    }
                } else if obs.dest_exists && obs.dest_verified_this_job {
                    let mut effects = Vec::new();
                    if obs.stage_exists {
                        effects.push(ImportEffect::CleanupStageFile);
                    }
                    effects.push(ImportEffect::ResumeDbCommitAndCleanup);
                    Ok(effects)
                } else if obs.dest_exists && !obs.dest_verified_this_job {
                    let reason = "destination file does not match this import job during recovery"
                        .to_owned();
                    if obs.stage_exists {
                        self.state = ImportState::Aborting { reason };
                        Ok(vec![
                            ImportEffect::PersistJournal,
                            ImportEffect::CleanupStageFile,
                        ])
                    } else {
                        self.state = ImportState::Failed { reason };
                        Ok(vec![ImportEffect::PersistJournal])
                    }
                } else {
                    let reason = "rolled back interrupted commit before atomic rename".to_owned();
                    if obs.stage_exists {
                        self.state = ImportState::RollingBack { reason };
                        Ok(vec![
                            ImportEffect::PersistJournal,
                            ImportEffect::CleanupStageFile,
                        ])
                    } else {
                        self.state = ImportState::RolledBack { reason };
                        Ok(vec![ImportEffect::PersistJournal])
                    }
                }
            }
            (ImportState::Aborting { reason }, ImportEvent::Recover(obs)) => {
                self.updated_at = now;
                if obs.stage_exists {
                    Ok(vec![ImportEffect::CleanupStageFile])
                } else {
                    self.state = ImportState::Failed {
                        reason: reason.clone(),
                    };
                    Ok(vec![ImportEffect::PersistJournal])
                }
            }
            (ImportState::RollingBack { reason }, ImportEvent::Recover(obs)) => {
                self.updated_at = now;
                if obs.stage_exists {
                    Ok(vec![ImportEffect::CleanupStageFile])
                } else {
                    self.state = ImportState::RolledBack {
                        reason: reason.clone(),
                    };
                    Ok(vec![ImportEffect::PersistJournal])
                }
            }
            (
                ImportState::Committed { .. }
                | ImportState::Failed { .. }
                | ImportState::RolledBack { .. },
                ImportEvent::Recover(_),
            ) => Ok(Vec::new()),
            _ => Err(TransitionError {
                state: state_label,
                event: event_label,
            }),
        }
    }
}

fn state_name(state: &ImportState) -> &'static str {
    match state {
        ImportState::Planned => "planned",
        ImportState::Staging { .. } => "staging",
        ImportState::Verifying { .. } => "verifying",
        ImportState::Committing { .. } => "committing",
        ImportState::Aborting { .. } => "aborting",
        ImportState::RollingBack { .. } => "rolling_back",
        ImportState::Committed { .. } => "committed",
        ImportState::Failed { .. } => "failed",
        ImportState::RolledBack { .. } => "rolled_back",
    }
}

fn event_name(event: &ImportEvent) -> &'static str {
    match event {
        ImportEvent::BeginStaging { .. } => "begin_staging",
        ImportEvent::Staged => "staged",
        ImportEvent::Verified { .. } => "verified",
        ImportEvent::Committed => "committed",
        ImportEvent::CleanupComplete => "cleanup_complete",
        ImportEvent::StepFailed { .. } => "step_failed",
        ImportEvent::Recover(_) => "recover",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackImportState {
    Validating,
    CommittingItems {
        next_index: usize,
        total_items: usize,
        committed_count: usize,
    },
    FinalizingDownload {
        committed_count: usize,
    },
    RescanningMediaServer {
        committed_count: usize,
    },
    FinalizingSources {
        committed_count: usize,
    },
    CleanupFailed {
        committed_count: usize,
        remaining_sources: usize,
        reason: String,
    },
    Completed {
        committed_count: usize,
        source_cleaned: bool,
    },
    PartiallyFailed {
        committed_count: usize,
        failed_index: usize,
        reason: String,
    },
    Rejected {
        reason: String,
    },
}

impl PackImportState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::PartiallyFailed { .. } | Self::Rejected { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackImportEvent {
    ValidationSucceeded {
        total_items: usize,
    },
    ValidationFailed {
        reason: String,
    },
    ItemCommitted {
        index: usize,
    },
    ItemFailed {
        index: usize,
        reason: String,
    },
    DownloadFinalized,
    DownloadFinalizationFailed {
        remaining_sources: usize,
        reason: String,
    },
    RescanFinished,
    SourcesCleaned,
    SourceCleanupFailed {
        remaining_sources: usize,
        reason: String,
    },
    RetrySourceCleanup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackImportEffect {
    CommitItem { index: usize },
    MarkDownloadImported,
    RescanConsolidatedDirectories,
    CleanupPackSources,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackImportMachine {
    pub mode: ImportMode,
    pub has_download: bool,
    pub state: PackImportState,
}

impl PackImportMachine {
    pub fn new(mode: ImportMode, has_download: bool) -> Self {
        Self {
            mode,
            has_download,
            state: PackImportState::Validating,
        }
    }

    pub fn for_cleanup_retry(
        mode: ImportMode,
        committed_count: usize,
        remaining_sources: usize,
        reason: String,
    ) -> Self {
        Self {
            mode,
            has_download: false,
            state: PackImportState::CleanupFailed {
                committed_count,
                remaining_sources,
                reason,
            },
        }
    }

    pub fn transition(
        &mut self,
        event: PackImportEvent,
    ) -> Result<Vec<PackImportEffect>, TransitionError> {
        let state_label = pack_state_name(&self.state);
        let event_label = pack_event_name(&event);

        match (&self.state, event) {
            (PackImportState::Validating, PackImportEvent::ValidationSucceeded { total_items })
                if total_items > 0 =>
            {
                self.state = PackImportState::CommittingItems {
                    next_index: 0,
                    total_items,
                    committed_count: 0,
                };
                Ok(vec![PackImportEffect::CommitItem { index: 0 }])
            }
            (PackImportState::Validating, PackImportEvent::ValidationFailed { reason }) => {
                self.state = PackImportState::Rejected { reason };
                Ok(Vec::new())
            }
            (
                PackImportState::CommittingItems {
                    next_index,
                    total_items,
                    committed_count,
                },
                PackImportEvent::ItemCommitted { index },
            ) if index == *next_index => {
                let new_committed = *committed_count + 1;
                let total = *total_items;
                if new_committed < total {
                    self.state = PackImportState::CommittingItems {
                        next_index: new_committed,
                        total_items: total,
                        committed_count: new_committed,
                    };
                    Ok(vec![PackImportEffect::CommitItem {
                        index: new_committed,
                    }])
                } else if self.has_download {
                    self.state = PackImportState::FinalizingDownload {
                        committed_count: new_committed,
                    };
                    Ok(vec![PackImportEffect::MarkDownloadImported])
                } else {
                    self.state = PackImportState::RescanningMediaServer {
                        committed_count: new_committed,
                    };
                    Ok(vec![PackImportEffect::RescanConsolidatedDirectories])
                }
            }
            (
                PackImportState::CommittingItems {
                    next_index,
                    committed_count,
                    ..
                },
                PackImportEvent::ItemFailed { index, reason },
            ) if index == *next_index => {
                self.state = PackImportState::PartiallyFailed {
                    committed_count: *committed_count,
                    failed_index: index,
                    reason,
                };
                Ok(Vec::new())
            }
            (
                PackImportState::FinalizingDownload { committed_count },
                PackImportEvent::DownloadFinalized,
            ) => {
                self.state = PackImportState::RescanningMediaServer {
                    committed_count: *committed_count,
                };
                Ok(vec![PackImportEffect::RescanConsolidatedDirectories])
            }
            (
                PackImportState::FinalizingDownload { committed_count },
                PackImportEvent::DownloadFinalizationFailed {
                    remaining_sources,
                    reason,
                },
            ) => {
                self.state = PackImportState::CleanupFailed {
                    committed_count: *committed_count,
                    remaining_sources,
                    reason,
                };
                Ok(Vec::new())
            }
            (
                PackImportState::RescanningMediaServer { committed_count },
                PackImportEvent::RescanFinished,
            ) => {
                let committed = *committed_count;
                if self.mode.removes_source() {
                    self.state = PackImportState::FinalizingSources {
                        committed_count: committed,
                    };
                    Ok(vec![PackImportEffect::CleanupPackSources])
                } else {
                    self.state = PackImportState::Completed {
                        committed_count: committed,
                        source_cleaned: false,
                    };
                    Ok(Vec::new())
                }
            }
            (
                PackImportState::FinalizingSources { committed_count },
                PackImportEvent::SourcesCleaned,
            ) => {
                self.state = PackImportState::Completed {
                    committed_count: *committed_count,
                    source_cleaned: true,
                };
                Ok(Vec::new())
            }
            (
                PackImportState::FinalizingSources { committed_count },
                PackImportEvent::SourceCleanupFailed {
                    remaining_sources,
                    reason,
                },
            ) => {
                self.state = PackImportState::CleanupFailed {
                    committed_count: *committed_count,
                    remaining_sources,
                    reason,
                };
                Ok(Vec::new())
            }
            (
                PackImportState::CleanupFailed {
                    committed_count, ..
                },
                PackImportEvent::RetrySourceCleanup,
            ) if self.mode.removes_source() => {
                self.state = PackImportState::FinalizingSources {
                    committed_count: *committed_count,
                };
                Ok(vec![PackImportEffect::CleanupPackSources])
            }
            _ => Err(TransitionError {
                state: state_label,
                event: event_label,
            }),
        }
    }
}

fn pack_state_name(state: &PackImportState) -> &'static str {
    match state {
        PackImportState::Validating => "validating",
        PackImportState::CommittingItems { .. } => "committing_items",
        PackImportState::FinalizingDownload { .. } => "finalizing_download",
        PackImportState::RescanningMediaServer { .. } => "rescanning_media_server",
        PackImportState::FinalizingSources { .. } => "finalizing_sources",
        PackImportState::CleanupFailed { .. } => "cleanup_failed",
        PackImportState::Completed { .. } => "completed",
        PackImportState::PartiallyFailed { .. } => "partially_failed",
        PackImportState::Rejected { .. } => "rejected",
    }
}

fn pack_event_name(event: &PackImportEvent) -> &'static str {
    match event {
        PackImportEvent::ValidationSucceeded { .. } => "validation_succeeded",
        PackImportEvent::ValidationFailed { .. } => "validation_failed",
        PackImportEvent::ItemCommitted { .. } => "item_committed",
        PackImportEvent::ItemFailed { .. } => "item_failed",
        PackImportEvent::DownloadFinalized => "download_finalized",
        PackImportEvent::DownloadFinalizationFailed { .. } => "download_finalization_failed",
        PackImportEvent::RescanFinished => "rescan_finished",
        PackImportEvent::SourcesCleaned => "sources_cleaned",
        PackImportEvent::SourceCleanupFailed { .. } => "source_cleanup_failed",
        PackImportEvent::RetrySourceCleanup => "retry_source_cleanup",
    }
}
