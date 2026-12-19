use rustarrr_domain::DownloadState;

use crate::error::{StoreError, StoreResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DownloadLifecycle {
    Active(DownloadState),
    ReadyToImport { seeding: bool },
    Failed,
    Imported { seeding: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PersistedDownloadTransition {
    pub state: DownloadState,
    pub imported: bool,
}

impl DownloadLifecycle {
    pub(crate) fn from_persisted(state: DownloadState, imported: bool) -> Self {
        if imported {
            return Self::Imported {
                seeding: matches!(state, DownloadState::Seeding),
            };
        }
        match state {
            DownloadState::Completed => Self::ReadyToImport { seeding: false },
            DownloadState::Seeding => Self::ReadyToImport { seeding: true },
            DownloadState::Failed => Self::Failed,
            active @ (DownloadState::Queued
            | DownloadState::Resolving
            | DownloadState::Downloading
            | DownloadState::Paused
            | DownloadState::ReroutedToBitTorrent) => Self::Active(active),
        }
    }

    pub(crate) fn is_delete_candidate(&self) -> bool {
        match self {
            Self::Active(_) | Self::ReadyToImport { .. } | Self::Failed => true,
            Self::Imported { seeding } => *seeding,
        }
    }

    pub(crate) fn to_persisted(self) -> PersistedDownloadTransition {
        match self {
            Self::Active(state) => PersistedDownloadTransition {
                state,
                imported: false,
            },
            Self::ReadyToImport { seeding } => PersistedDownloadTransition {
                state: if seeding {
                    DownloadState::Seeding
                } else {
                    DownloadState::Completed
                },
                imported: false,
            },
            Self::Failed => PersistedDownloadTransition {
                state: DownloadState::Failed,
                imported: false,
            },
            Self::Imported { seeding } => PersistedDownloadTransition {
                state: if seeding {
                    DownloadState::Seeding
                } else {
                    DownloadState::Completed
                },
                imported: true,
            },
        }
    }
}

pub(crate) fn transition_grab(
    current: Option<DownloadLifecycle>,
    requested_state: DownloadState,
) -> StoreResult<PersistedDownloadTransition> {
    if matches!(requested_state, DownloadState::Failed) {
        return Err(StoreError::InvalidInput(
            "cannot grab a download directly in failed state".to_owned(),
        ));
    }
    match current {
        None | Some(DownloadLifecycle::Active(_) | DownloadLifecycle::Failed) => {
            Ok(PersistedDownloadTransition {
                state: requested_state,
                imported: false,
            })
        }
        Some(DownloadLifecycle::ReadyToImport { .. }) => Err(StoreError::InvalidInput(
            "cannot re-grab a completed download awaiting import".to_owned(),
        )),
        Some(DownloadLifecycle::Imported { .. }) => Err(StoreError::InvalidInput(
            "cannot re-grab an already imported download".to_owned(),
        )),
    }
}

pub(crate) fn transition_progress(
    current: DownloadLifecycle,
    next_state: DownloadState,
) -> StoreResult<PersistedDownloadTransition> {
    match current {
        DownloadLifecycle::Active(_) => Ok(PersistedDownloadTransition {
            state: next_state,
            imported: false,
        }),
        DownloadLifecycle::ReadyToImport { .. } => match next_state {
            DownloadState::Completed | DownloadState::Seeding | DownloadState::Failed => {
                Ok(PersistedDownloadTransition {
                    state: next_state,
                    imported: false,
                })
            }
            _ => Err(StoreError::InvalidInput(format!(
                "cannot revert completed download to {next_state:?}"
            ))),
        },
        DownloadLifecycle::Failed => Err(StoreError::InvalidInput(format!(
            "cannot apply progress transition {next_state:?} to failed download"
        ))),
        DownloadLifecycle::Imported { seeding: true } => match next_state {
            DownloadState::Seeding | DownloadState::Completed => Ok(PersistedDownloadTransition {
                state: next_state,
                imported: true,
            }),
            _ => Err(StoreError::InvalidInput(format!(
                "cannot revert imported download to {next_state:?}"
            ))),
        },
        DownloadLifecycle::Imported { seeding: false } => Err(StoreError::InvalidInput(format!(
            "cannot apply progress transition {next_state:?} to finalized imported download"
        ))),
    }
}

pub(crate) fn transition_import(
    current: DownloadLifecycle,
) -> StoreResult<PersistedDownloadTransition> {
    match current {
        DownloadLifecycle::Active(_) => Ok(PersistedDownloadTransition {
            state: DownloadState::Completed,
            imported: true,
        }),
        DownloadLifecycle::ReadyToImport { seeding } | DownloadLifecycle::Imported { seeding } => {
            Ok(PersistedDownloadTransition {
                state: if seeding {
                    DownloadState::Seeding
                } else {
                    DownloadState::Completed
                },
                imported: true,
            })
        }
        DownloadLifecycle::Failed => Err(StoreError::InvalidInput(
            "cannot import a failed download".to_owned(),
        )),
    }
}
