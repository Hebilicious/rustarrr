use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum SubtitleJobState {
    Pending,
    SearchingProviders,
    CheckingEmbedded,
    ValidatingCandidate {
        source: String,
    },
    Syncing {
        source: String,
    },
    TranslatingFallback,
    WritingSidecar {
        source: String,
        synced: bool,
    },
    CommittingRecord {
        path: String,
        source: String,
        synced: bool,
    },
    RollingBackSidecar {
        path: String,
        reason: String,
    },
    RollbackFailed {
        path: String,
        commit_error: String,
        rollback_error: String,
    },
    Ready {
        path: String,
        source: String,
        synced: bool,
    },
    Failed {
        reason: String,
    },
}

impl SubtitleJobState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Ready { .. } | Self::Failed { .. } | Self::RollbackFailed { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtitleJobEvent {
    StartSearch,
    CandidateDownloaded { source: String },
    ProvidersExhausted,
    EmbeddedExtracted { source: String },
    EmbeddedUnavailable,
    GuardPassed,
    GuardRejected { reason: String },
    SyncCompleted { synced: bool },
    TranslationCompleted,
    TranslationUnavailable { reason: String },
    SidecarWritten { path: String },
    RecordCommitted,
    RecordCommitFailed { reason: String },
    RollbackCompleted,
    RollbackFailed { reason: String },
    StepFailed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("event `{event}` is not valid in subtitle job state `{state}`")]
pub struct SubtitleTransitionError {
    pub state: &'static str,
    pub event: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleJobMachine {
    pub media_file_id: String,
    pub language: String,
    pub state: SubtitleJobState,
    pub attempted_sources: Vec<String>,
    pub rejections: Vec<String>,
}

impl SubtitleJobMachine {
    pub fn new(media_file_id: impl Into<String>, language: impl Into<String>) -> Self {
        Self {
            media_file_id: media_file_id.into(),
            language: language.into(),
            state: SubtitleJobState::Pending,
            attempted_sources: Vec::new(),
            rejections: Vec::new(),
        }
    }

    pub fn transition(
        &mut self,
        event: SubtitleJobEvent,
    ) -> Result<&SubtitleJobState, SubtitleTransitionError> {
        let state_label = state_name(&self.state);
        let event_label = event_name(&event);

        match (&self.state, event) {
            (SubtitleJobState::Pending, SubtitleJobEvent::StartSearch) => {
                self.state = SubtitleJobState::SearchingProviders;
            }
            (
                SubtitleJobState::SearchingProviders,
                SubtitleJobEvent::CandidateDownloaded { source },
            ) => {
                self.attempted_sources.push(source.clone());
                self.state = SubtitleJobState::ValidatingCandidate { source };
            }
            (SubtitleJobState::SearchingProviders, SubtitleJobEvent::ProvidersExhausted) => {
                self.state = SubtitleJobState::CheckingEmbedded;
            }
            (
                SubtitleJobState::CheckingEmbedded,
                SubtitleJobEvent::EmbeddedExtracted { source },
            ) => {
                self.attempted_sources.push(source.clone());
                self.state = SubtitleJobState::ValidatingCandidate { source };
            }
            (SubtitleJobState::CheckingEmbedded, SubtitleJobEvent::EmbeddedUnavailable) => {
                self.state = SubtitleJobState::TranslatingFallback;
            }
            (SubtitleJobState::ValidatingCandidate { source }, SubtitleJobEvent::GuardPassed) => {
                let source = source.clone();
                self.state = SubtitleJobState::Syncing { source };
            }
            (
                SubtitleJobState::ValidatingCandidate { source },
                SubtitleJobEvent::GuardRejected { reason },
            ) => {
                let from_embedded = source.starts_with("embedded:");
                self.rejections.push(format!("{source}: {reason}"));
                self.state = if from_embedded {
                    SubtitleJobState::TranslatingFallback
                } else {
                    SubtitleJobState::SearchingProviders
                };
            }
            (SubtitleJobState::Syncing { source }, SubtitleJobEvent::SyncCompleted { synced }) => {
                let source = source.clone();
                self.state = SubtitleJobState::WritingSidecar { source, synced };
            }
            (SubtitleJobState::TranslatingFallback, SubtitleJobEvent::TranslationCompleted) => {
                self.attempted_sources.push("llm-translate".to_owned());
                self.state = SubtitleJobState::WritingSidecar {
                    source: "llm-translate".to_owned(),
                    synced: true,
                };
            }
            (
                SubtitleJobState::TranslatingFallback,
                SubtitleJobEvent::TranslationUnavailable { reason },
            ) => {
                self.rejections.push(reason.clone());
                self.state = SubtitleJobState::Failed { reason };
            }
            (
                SubtitleJobState::WritingSidecar { source, synced },
                SubtitleJobEvent::SidecarWritten { path },
            ) => {
                let source = source.clone();
                let synced = *synced;
                self.state = SubtitleJobState::CommittingRecord {
                    path,
                    source,
                    synced,
                };
            }
            (
                SubtitleJobState::CommittingRecord {
                    path,
                    source,
                    synced,
                },
                SubtitleJobEvent::RecordCommitted,
            ) => {
                let path = path.clone();
                let source = source.clone();
                let synced = *synced;
                self.state = SubtitleJobState::Ready {
                    path,
                    source,
                    synced,
                };
            }
            (
                SubtitleJobState::CommittingRecord { path, .. },
                SubtitleJobEvent::RecordCommitFailed { reason },
            ) => {
                let path = path.clone();
                self.rejections.push(reason.clone());
                self.state = SubtitleJobState::RollingBackSidecar { path, reason };
            }
            (
                SubtitleJobState::RollingBackSidecar { reason, .. },
                SubtitleJobEvent::RollbackCompleted,
            ) => {
                let reason = reason.clone();
                self.state = SubtitleJobState::Failed { reason };
            }
            (
                SubtitleJobState::RollingBackSidecar { path, reason },
                SubtitleJobEvent::RollbackFailed {
                    reason: rollback_error,
                },
            ) => {
                let path = path.clone();
                let commit_error = reason.clone();
                self.rejections
                    .push(format!("rollback failed: {rollback_error}"));
                self.state = SubtitleJobState::RollbackFailed {
                    path,
                    commit_error,
                    rollback_error,
                };
            }
            (state, SubtitleJobEvent::StepFailed { reason })
                if !state.is_terminal()
                    && !matches!(
                        state,
                        SubtitleJobState::CommittingRecord { .. }
                            | SubtitleJobState::RollingBackSidecar { .. }
                    ) =>
            {
                self.rejections.push(reason.clone());
                self.state = SubtitleJobState::Failed { reason };
            }
            _ => {
                return Err(SubtitleTransitionError {
                    state: state_label,
                    event: event_label,
                });
            }
        }

        Ok(&self.state)
    }
}

fn state_name(state: &SubtitleJobState) -> &'static str {
    match state {
        SubtitleJobState::Pending => "pending",
        SubtitleJobState::SearchingProviders => "searching_providers",
        SubtitleJobState::CheckingEmbedded => "checking_embedded",
        SubtitleJobState::ValidatingCandidate { .. } => "validating_candidate",
        SubtitleJobState::Syncing { .. } => "syncing",
        SubtitleJobState::TranslatingFallback => "translating_fallback",
        SubtitleJobState::WritingSidecar { .. } => "writing_sidecar",
        SubtitleJobState::CommittingRecord { .. } => "committing_record",
        SubtitleJobState::RollingBackSidecar { .. } => "rolling_back_sidecar",
        SubtitleJobState::RollbackFailed { .. } => "rollback_failed",
        SubtitleJobState::Ready { .. } => "ready",
        SubtitleJobState::Failed { .. } => "failed",
    }
}

fn event_name(event: &SubtitleJobEvent) -> &'static str {
    match event {
        SubtitleJobEvent::StartSearch => "start_search",
        SubtitleJobEvent::CandidateDownloaded { .. } => "candidate_downloaded",
        SubtitleJobEvent::ProvidersExhausted => "providers_exhausted",
        SubtitleJobEvent::EmbeddedExtracted { .. } => "embedded_extracted",
        SubtitleJobEvent::EmbeddedUnavailable => "embedded_unavailable",
        SubtitleJobEvent::GuardPassed => "guard_passed",
        SubtitleJobEvent::GuardRejected { .. } => "guard_rejected",
        SubtitleJobEvent::SyncCompleted { .. } => "sync_completed",
        SubtitleJobEvent::TranslationCompleted => "translation_completed",
        SubtitleJobEvent::TranslationUnavailable { .. } => "translation_unavailable",
        SubtitleJobEvent::SidecarWritten { .. } => "sidecar_written",
        SubtitleJobEvent::RecordCommitted => "record_committed",
        SubtitleJobEvent::RecordCommitFailed { .. } => "record_commit_failed",
        SubtitleJobEvent::RollbackCompleted => "rollback_completed",
        SubtitleJobEvent::RollbackFailed { .. } => "rollback_failed",
        SubtitleJobEvent::StepFailed { .. } => "step_failed",
    }
}
