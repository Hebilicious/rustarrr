use rustarrr_domain::{DownloadProtocol, DownloadState};
use serde::{Deserialize, Serialize};

use crate::error::{DownloadError, DownloadFailureCause, DownloadResult};
use crate::http::progress_bps;
use crate::seeding::SeedingPolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratorState {
    Queued,
    Submitting,
    Active,
    WaitingCache,
    Downloading,
    Completed,
    Seeding,
    Rerouted,
    Failed,
    Cancelled,
    Imported,
}

impl OrchestratorState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Submitting => "submitting",
            Self::Active => "active",
            Self::WaitingCache => "waiting_cache",
            Self::Downloading => "downloading",
            Self::Completed => "completed",
            Self::Seeding => "seeding",
            Self::Rerouted => "rerouted",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Imported => "imported",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "queued" => Some(Self::Queued),
            "submitting" => Some(Self::Submitting),
            "active" => Some(Self::Active),
            "waiting_cache" => Some(Self::WaitingCache),
            "downloading" => Some(Self::Downloading),
            "completed" => Some(Self::Completed),
            "seeding" => Some(Self::Seeding),
            "rerouted" => Some(Self::Rerouted),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "imported" => Some(Self::Imported),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled | Self::Imported)
    }

    pub fn to_domain_state(self) -> DownloadState {
        match self {
            Self::Queued => DownloadState::Queued,
            Self::Submitting | Self::Active | Self::WaitingCache => DownloadState::Resolving,
            Self::Downloading => DownloadState::Downloading,
            Self::Completed | Self::Imported => DownloadState::Completed,
            Self::Seeding => DownloadState::Seeding,
            Self::Rerouted => DownloadState::ReroutedToBitTorrent,
            Self::Failed | Self::Cancelled => DownloadState::Failed,
        }
    }

    pub fn from_domain_state(state: DownloadState, imported: bool) -> Self {
        if imported && !matches!(state, DownloadState::Seeding) {
            return Self::Imported;
        }
        match state {
            DownloadState::Queued => Self::Queued,
            DownloadState::Resolving => Self::Active,
            DownloadState::Downloading | DownloadState::Paused => Self::Downloading,
            DownloadState::Completed => Self::Completed,
            DownloadState::Seeding => Self::Seeding,
            DownloadState::ReroutedToBitTorrent => Self::Rerouted,
            DownloadState::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchestratorEvent {
    BeginSubmit,
    Submitted {
        external_id: String,
        waiting_cache: bool,
    },
    CachePending {
        progress_bps: Option<u16>,
    },
    DownloadStarted {
        total_bytes: u64,
    },
    Progress {
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    TransferCompleted {
        output_path: String,
        total_bytes: u64,
    },
    SeedingProgress {
        uploaded_bytes: u64,
        total_bytes: u64,
        seed_elapsed_secs: u64,
    },
    MarkImported,
    ClientFailure {
        cause: DownloadFailureCause,
    },
    Cancel {
        delete_files: bool,
        reason: Option<String>,
    },
}

impl OrchestratorEvent {
    pub fn name(&self) -> &'static str {
        match self {
            Self::BeginSubmit => "begin_submit",
            Self::Submitted { .. } => "submitted",
            Self::CachePending { .. } => "cache_pending",
            Self::DownloadStarted { .. } => "download_started",
            Self::Progress { .. } => "progress",
            Self::TransferCompleted { .. } => "transfer_completed",
            Self::SeedingProgress { .. } => "seeding_progress",
            Self::MarkImported => "mark_imported",
            Self::ClientFailure { .. } => "client_failure",
            Self::Cancel { .. } => "cancel",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MachineEffect {
    SubmitToClient {
        protocol: DownloadProtocol,
    },
    CleanupRemote {
        protocol: DownloadProtocol,
        external_id: String,
    },
    RemoveTorrentKeepFiles {
        protocol: DownloadProtocol,
        external_id: String,
    },
    CancelOnClient {
        protocol: DownloadProtocol,
        external_id: String,
        delete_files: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadMachine {
    state: OrchestratorState,
    protocol: DownloadProtocol,
    fallback_protocol: Option<DownloadProtocol>,
    seeding_policy: SeedingPolicy,
    external_id: Option<String>,
    rerouted_from: Option<DownloadProtocol>,
    failure_cause: Option<DownloadFailureCause>,
    output_path: Option<String>,
    downloaded_bytes: u64,
    total_bytes: u64,
    uploaded_bytes: u64,
    progress_bps: u16,
    imported: bool,
}

impl DownloadMachine {
    pub fn new(
        protocol: DownloadProtocol,
        fallback_protocol: Option<DownloadProtocol>,
        seeding_policy: SeedingPolicy,
    ) -> Self {
        let valid_fallback = fallback_protocol.filter(|p| {
            matches!(
                p,
                DownloadProtocol::BitTorrent | DownloadProtocol::QBittorrent
            )
        });
        Self {
            state: OrchestratorState::Queued,
            protocol,
            fallback_protocol: valid_fallback,
            seeding_policy,
            external_id: None,
            rerouted_from: None,
            failure_cause: None,
            output_path: None,
            downloaded_bytes: 0,
            total_bytes: 0,
            uploaded_bytes: 0,
            progress_bps: 0,
            imported: false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_persisted(
        state: OrchestratorState,
        protocol: DownloadProtocol,
        fallback_protocol: Option<DownloadProtocol>,
        seeding_policy: SeedingPolicy,
        external_id: Option<String>,
        rerouted_from: Option<DownloadProtocol>,
        failure_cause: Option<DownloadFailureCause>,
        output_path: Option<String>,
        downloaded_bytes: u64,
        total_bytes: u64,
        progress_bps: u16,
        imported: bool,
    ) -> Self {
        let valid_fallback = fallback_protocol.filter(|p| {
            matches!(
                p,
                DownloadProtocol::BitTorrent | DownloadProtocol::QBittorrent
            )
        });
        Self {
            state,
            protocol,
            fallback_protocol: valid_fallback,
            seeding_policy,
            external_id,
            rerouted_from,
            failure_cause,
            output_path,
            downloaded_bytes,
            total_bytes,
            uploaded_bytes: 0,
            progress_bps,
            imported,
        }
    }

    pub fn state(&self) -> OrchestratorState {
        self.state
    }

    pub fn protocol(&self) -> DownloadProtocol {
        self.protocol
    }

    pub fn fallback_protocol(&self) -> Option<DownloadProtocol> {
        self.fallback_protocol
    }

    pub fn seeding_policy(&self) -> SeedingPolicy {
        self.seeding_policy
    }

    pub fn external_id(&self) -> Option<&str> {
        self.external_id.as_deref()
    }

    pub fn rerouted_from(&self) -> Option<DownloadProtocol> {
        self.rerouted_from
    }

    pub fn failure_cause(&self) -> Option<&DownloadFailureCause> {
        self.failure_cause.as_ref()
    }

    pub fn output_path(&self) -> Option<&str> {
        self.output_path.as_deref()
    }

    pub fn downloaded_bytes(&self) -> u64 {
        self.downloaded_bytes
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    pub fn uploaded_bytes(&self) -> u64 {
        self.uploaded_bytes
    }

    pub fn progress_bps(&self) -> u16 {
        self.progress_bps
    }

    pub fn imported(&self) -> bool {
        self.imported
    }

    pub fn apply(&mut self, event: OrchestratorEvent) -> DownloadResult<Vec<MachineEffect>> {
        if self.state.is_terminal() {
            return Err(DownloadError::InvalidTransition {
                from: self.state,
                event: event.name(),
            });
        }

        let invalid = |state: OrchestratorState, ev: &OrchestratorEvent| {
            Err(DownloadError::InvalidTransition {
                from: state,
                event: ev.name(),
            })
        };

        let mut effects = Vec::new();

        match (&self.state, &event) {
            (
                OrchestratorState::Queued | OrchestratorState::Rerouted,
                OrchestratorEvent::BeginSubmit,
            ) => {
                self.state = OrchestratorState::Submitting;
                effects.push(MachineEffect::SubmitToClient {
                    protocol: self.protocol,
                });
            }

            (
                OrchestratorState::Submitting | OrchestratorState::Rerouted,
                OrchestratorEvent::Submitted {
                    external_id,
                    waiting_cache,
                },
            ) => {
                self.external_id = Some(external_id.clone());
                self.state = if *waiting_cache {
                    OrchestratorState::WaitingCache
                } else {
                    OrchestratorState::Active
                };
            }

            (
                OrchestratorState::Active | OrchestratorState::WaitingCache,
                OrchestratorEvent::CachePending {
                    progress_bps: maybe_bps,
                },
            ) => {
                self.state = OrchestratorState::WaitingCache;
                if let Some(bps) = maybe_bps {
                    self.progress_bps = (*bps).min(10_000);
                }
            }

            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                OrchestratorEvent::DownloadStarted { total_bytes },
            ) => {
                self.state = OrchestratorState::Downloading;
                if *total_bytes > 0 {
                    self.total_bytes = *total_bytes;
                }
            }

            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                OrchestratorEvent::Progress {
                    downloaded_bytes,
                    total_bytes,
                },
            ) => {
                self.state = OrchestratorState::Downloading;
                self.downloaded_bytes = *downloaded_bytes;
                if *total_bytes > 0 {
                    self.total_bytes = *total_bytes;
                }
                let effective_total = self.total_bytes.max(*downloaded_bytes);
                self.progress_bps = progress_bps(*downloaded_bytes, effective_total);
            }

            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                OrchestratorEvent::TransferCompleted {
                    output_path,
                    total_bytes,
                },
            ) => {
                self.output_path = Some(output_path.clone());
                if *total_bytes > 0 {
                    self.total_bytes = *total_bytes;
                }
                self.downloaded_bytes = self.total_bytes.max(self.downloaded_bytes);
                self.progress_bps = 10_000;

                let should_seed = self.protocol != DownloadProtocol::RealDebrid
                    && self.seeding_policy.should_seed_after_complete();

                if should_seed {
                    self.state = OrchestratorState::Seeding;
                } else {
                    self.state = OrchestratorState::Completed;
                    if self.protocol != DownloadProtocol::RealDebrid
                        && let Some(ext_id) = self.external_id.clone()
                    {
                        effects.push(MachineEffect::RemoveTorrentKeepFiles {
                            protocol: self.protocol,
                            external_id: ext_id,
                        });
                    }
                }
            }

            (
                OrchestratorState::Seeding,
                OrchestratorEvent::SeedingProgress {
                    uploaded_bytes,
                    total_bytes,
                    seed_elapsed_secs,
                },
            ) => {
                self.uploaded_bytes = *uploaded_bytes;
                if *total_bytes > 0 {
                    self.total_bytes = *total_bytes;
                }
                if self.seeding_policy.is_seeding_complete(
                    self.uploaded_bytes,
                    self.total_bytes,
                    *seed_elapsed_secs,
                ) {
                    if let Some(ext_id) = self.external_id.clone() {
                        effects.push(MachineEffect::RemoveTorrentKeepFiles {
                            protocol: self.protocol,
                            external_id: ext_id,
                        });
                    }
                    self.state = if self.imported {
                        OrchestratorState::Imported
                    } else {
                        OrchestratorState::Completed
                    };
                }
            }

            (OrchestratorState::Completed, OrchestratorEvent::MarkImported) => {
                self.imported = true;
                self.state = OrchestratorState::Imported;
            }

            (OrchestratorState::Seeding, OrchestratorEvent::MarkImported) => {
                self.imported = true;
                if self
                    .seeding_policy
                    .is_seeding_complete(self.uploaded_bytes, self.total_bytes, 0)
                {
                    if let Some(ext_id) = self.external_id.clone() {
                        effects.push(MachineEffect::RemoveTorrentKeepFiles {
                            protocol: self.protocol,
                            external_id: ext_id,
                        });
                    }
                    self.state = OrchestratorState::Imported;
                }
            }

            (
                OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Seeding,
                OrchestratorEvent::ClientFailure { cause },
            ) => {
                let can_reroute = self.protocol == DownloadProtocol::RealDebrid
                    && cause.is_reroutable_to_bittorrent()
                    && self.fallback_protocol.is_some()
                    && !matches!(
                        self.state,
                        OrchestratorState::Rerouted | OrchestratorState::Seeding
                    );

                if can_reroute {
                    let fallback = self.fallback_protocol.expect("checked Some above");
                    if let Some(prev_id) = self.external_id.take() {
                        effects.push(MachineEffect::CleanupRemote {
                            protocol: DownloadProtocol::RealDebrid,
                            external_id: prev_id,
                        });
                    }
                    self.rerouted_from = Some(DownloadProtocol::RealDebrid);
                    self.protocol = fallback;
                    self.failure_cause = Some(cause.clone());
                    self.downloaded_bytes = 0;
                    self.progress_bps = 0;
                    self.state = OrchestratorState::Rerouted;
                    effects.push(MachineEffect::SubmitToClient { protocol: fallback });
                } else {
                    if self.protocol == DownloadProtocol::RealDebrid
                        && matches!(cause, DownloadFailureCause::InvalidPayload { .. })
                        && let Some(prev_id) = self.external_id.clone()
                    {
                        effects.push(MachineEffect::CleanupRemote {
                            protocol: DownloadProtocol::RealDebrid,
                            external_id: prev_id,
                        });
                    }
                    self.failure_cause = Some(cause.clone());
                    self.state = OrchestratorState::Failed;
                }
            }

            (
                OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Completed
                | OrchestratorState::Seeding,
                OrchestratorEvent::Cancel {
                    delete_files,
                    reason,
                },
            ) => {
                if let Some(ext_id) = self.external_id.clone() {
                    effects.push(MachineEffect::CancelOnClient {
                        protocol: self.protocol,
                        external_id: ext_id,
                        delete_files: *delete_files,
                    });
                }
                self.failure_cause = Some(DownloadFailureCause::Cancelled {
                    detail: reason
                        .clone()
                        .unwrap_or_else(|| "cancelled by caller".to_owned()),
                });
                self.state = OrchestratorState::Cancelled;
            }

            _ => return invalid(self.state, &event),
        }

        Ok(effects)
    }
}
