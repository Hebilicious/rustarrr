use thiserror::Error;

use crate::schema::{DownloadProtocol, DownloadState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadEvent {
    BeginResolve,
    Progress {
        progress_bps: u16,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Pause,
    Resume,
    RerouteToBitTorrent {
        cause: String,
    },
    Complete {
        output_path: String,
    },
    StartSeeding,
    Fail {
        cause: String,
    },
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[error("invalid download transition from {from:?} on {event}")]
pub struct DownloadTransitionError {
    pub from: DownloadState,
    pub event: &'static str,
}

impl DownloadEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::BeginResolve => "begin_resolve",
            Self::Progress { .. } => "progress",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::RerouteToBitTorrent { .. } => "reroute_to_bit_torrent",
            Self::Complete { .. } => "complete",
            Self::StartSeeding => "start_seeding",
            Self::Fail { .. } => "fail",
            Self::Cancel => "cancel",
        }
    }
}

pub fn transition_download(
    state: DownloadState,
    protocol: DownloadProtocol,
    event: &DownloadEvent,
) -> Result<DownloadState, DownloadTransitionError> {
    let invalid = || DownloadTransitionError {
        from: state,
        event: event.name(),
    };

    if let DownloadEvent::RerouteToBitTorrent { cause } = event
        && (protocol != DownloadProtocol::RealDebrid || !cause.eq_ignore_ascii_case("infringing"))
    {
        return Err(invalid());
    }

    match (state, event) {
        (DownloadState::Queued, DownloadEvent::BeginResolve) => Ok(DownloadState::Resolving),
        (DownloadState::Queued, DownloadEvent::Progress { .. }) => Ok(DownloadState::Downloading),
        (DownloadState::Queued, DownloadEvent::Pause) => Ok(DownloadState::Paused),
        (DownloadState::Queued, DownloadEvent::RerouteToBitTorrent { .. }) => {
            Ok(DownloadState::ReroutedToBitTorrent)
        }
        (DownloadState::Queued, DownloadEvent::Complete { .. }) => Ok(DownloadState::Completed),
        (DownloadState::Queued, DownloadEvent::Fail { .. } | DownloadEvent::Cancel) => {
            Ok(DownloadState::Failed)
        }

        (DownloadState::Resolving, DownloadEvent::Progress { .. }) => {
            Ok(DownloadState::Downloading)
        }
        (DownloadState::Resolving, DownloadEvent::Pause) => Ok(DownloadState::Paused),
        (DownloadState::Resolving, DownloadEvent::RerouteToBitTorrent { .. }) => {
            Ok(DownloadState::ReroutedToBitTorrent)
        }
        (DownloadState::Resolving, DownloadEvent::Complete { .. }) => Ok(DownloadState::Completed),
        (DownloadState::Resolving, DownloadEvent::Fail { .. } | DownloadEvent::Cancel) => {
            Ok(DownloadState::Failed)
        }

        (DownloadState::Downloading, DownloadEvent::Progress { .. }) => {
            Ok(DownloadState::Downloading)
        }
        (DownloadState::Downloading, DownloadEvent::Pause) => Ok(DownloadState::Paused),
        (DownloadState::Downloading, DownloadEvent::RerouteToBitTorrent { .. }) => {
            Ok(DownloadState::ReroutedToBitTorrent)
        }
        (DownloadState::Downloading, DownloadEvent::Complete { .. }) => {
            Ok(DownloadState::Completed)
        }
        (DownloadState::Downloading, DownloadEvent::Fail { .. } | DownloadEvent::Cancel) => {
            Ok(DownloadState::Failed)
        }

        (DownloadState::Paused, DownloadEvent::Resume) => Ok(DownloadState::Downloading),
        (DownloadState::Paused, DownloadEvent::Fail { .. } | DownloadEvent::Cancel) => {
            Ok(DownloadState::Failed)
        }

        (DownloadState::ReroutedToBitTorrent, DownloadEvent::BeginResolve) => {
            Ok(DownloadState::Resolving)
        }
        (DownloadState::ReroutedToBitTorrent, DownloadEvent::Progress { .. }) => {
            Ok(DownloadState::Downloading)
        }
        (DownloadState::ReroutedToBitTorrent, DownloadEvent::Pause) => Ok(DownloadState::Paused),
        (DownloadState::ReroutedToBitTorrent, DownloadEvent::Complete { .. }) => {
            Ok(DownloadState::Completed)
        }
        (
            DownloadState::ReroutedToBitTorrent,
            DownloadEvent::Fail { .. } | DownloadEvent::Cancel,
        ) => Ok(DownloadState::Failed),

        (DownloadState::Completed, DownloadEvent::StartSeeding) => Ok(DownloadState::Seeding),

        (DownloadState::Completed, _)
        | (DownloadState::Seeding, _)
        | (DownloadState::Failed, _) => Err(invalid()),

        _ => Err(invalid()),
    }
}
