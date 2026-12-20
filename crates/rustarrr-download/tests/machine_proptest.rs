use proptest::prelude::*;
use rustarrr_domain::DownloadProtocol;
use rustarrr_download::{
    DownloadFailureCause, DownloadMachine, MachineEffect, OrchestratorEvent, OrchestratorState,
    SeedingPolicy,
};

#[derive(Debug, Clone)]
enum ModelAction {
    BeginSubmit,
    Submitted {
        waiting_cache: bool,
    },
    CachePending {
        bps: Option<u16>,
    },
    DownloadStarted {
        total: u64,
    },
    Progress {
        downloaded: u64,
        total: u64,
    },
    TransferCompleted {
        total: u64,
    },
    SeedingProgress {
        uploaded: u64,
        total: u64,
        elapsed: u64,
    },
    MarkImported,
    FailInfringing,
    FailMagnetConversionStalled,
    FailRateLimited,
    FailUnauthorized,
    FailClientError,
    Cancel {
        delete_files: bool,
    },
}

fn arb_action() -> impl Strategy<Value = ModelAction> {
    prop_oneof![
        Just(ModelAction::BeginSubmit),
        any::<bool>().prop_map(|waiting_cache| ModelAction::Submitted { waiting_cache }),
        prop::option::of(0u16..=10_000).prop_map(|bps| ModelAction::CachePending { bps }),
        (1u64..=10_000).prop_map(|total| ModelAction::DownloadStarted { total }),
        (0u64..=10_000, 1u64..=10_000)
            .prop_map(|(downloaded, total)| ModelAction::Progress { downloaded, total }),
        (1u64..=10_000).prop_map(|total| ModelAction::TransferCompleted { total }),
        (0u64..=30_000, 1u64..=10_000, 0u64..=7_200).prop_map(|(uploaded, total, elapsed)| {
            ModelAction::SeedingProgress {
                uploaded,
                total,
                elapsed,
            }
        }),
        Just(ModelAction::MarkImported),
        Just(ModelAction::FailInfringing),
        Just(ModelAction::FailMagnetConversionStalled),
        Just(ModelAction::FailRateLimited),
        Just(ModelAction::FailUnauthorized),
        Just(ModelAction::FailClientError),
        any::<bool>().prop_map(|delete_files| ModelAction::Cancel { delete_files }),
    ]
}

fn arb_protocol() -> impl Strategy<Value = DownloadProtocol> {
    prop_oneof![
        Just(DownloadProtocol::RealDebrid),
        Just(DownloadProtocol::BitTorrent),
        Just(DownloadProtocol::QBittorrent),
    ]
}

fn arb_fallback() -> impl Strategy<Value = Option<DownloadProtocol>> {
    prop_oneof![
        Just(None),
        Just(Some(DownloadProtocol::BitTorrent)),
        Just(Some(DownloadProtocol::QBittorrent)),
    ]
}

fn arb_seeding_policy() -> impl Strategy<Value = SeedingPolicy> {
    prop_oneof![
        Just(SeedingPolicy::MoveAndRemoveAtZero),
        (0u32..=25_000, prop::option::of(0u64..=3_600)).prop_map(
            |(target_ratio_bps, max_seed_secs)| {
                SeedingPolicy::HardlinkAndSeed {
                    target_ratio_bps,
                    max_seed_secs,
                }
            }
        ),
    ]
}

struct OracleModel {
    state: OrchestratorState,
    protocol: DownloadProtocol,
    fallback: Option<DownloadProtocol>,
    policy: SeedingPolicy,
    has_external_id: bool,
    rerouted_from: Option<DownloadProtocol>,
    imported: bool,
    total_bytes: u64,
    uploaded_bytes: u64,
}

impl OracleModel {
    fn new(
        protocol: DownloadProtocol,
        fallback: Option<DownloadProtocol>,
        policy: SeedingPolicy,
    ) -> Self {
        Self {
            state: OrchestratorState::Queued,
            protocol,
            fallback,
            policy,
            has_external_id: false,
            rerouted_from: None,
            imported: false,
            total_bytes: 0,
            uploaded_bytes: 0,
        }
    }

    fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            OrchestratorState::Failed | OrchestratorState::Cancelled | OrchestratorState::Imported
        )
    }

    fn seed_policy_wants_seed(&self) -> bool {
        if self.protocol == DownloadProtocol::RealDebrid {
            return false;
        }
        match self.policy {
            SeedingPolicy::MoveAndRemoveAtZero => false,
            SeedingPolicy::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => target_ratio_bps > 0 || max_seed_secs.is_some_and(|s| s > 0),
        }
    }

    fn seed_done(&self, uploaded: u64, total: u64, elapsed: u64) -> bool {
        match self.policy {
            SeedingPolicy::MoveAndRemoveAtZero => true,
            SeedingPolicy::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => {
                let ratio_ok = target_ratio_bps == 0
                    || (total > 0
                        && u128::from(uploaded) * 10_000
                            >= u128::from(total) * u128::from(target_ratio_bps));
                let time_ok = max_seed_secs.is_some_and(|m| elapsed >= m);
                ratio_ok || time_ok
            }
        }
    }

    fn step(&mut self, action: &ModelAction) -> Result<bool, ()> {
        if self.is_terminal() {
            return Err(());
        }
        let mut expected_remove_keep_files = false;

        match (self.state, action) {
            (OrchestratorState::Queued | OrchestratorState::Rerouted, ModelAction::BeginSubmit) => {
                self.state = OrchestratorState::Submitting;
            }
            (
                OrchestratorState::Submitting | OrchestratorState::Rerouted,
                ModelAction::Submitted { waiting_cache },
            ) => {
                self.has_external_id = true;
                self.state = if *waiting_cache {
                    OrchestratorState::WaitingCache
                } else {
                    OrchestratorState::Active
                };
            }
            (
                OrchestratorState::Active | OrchestratorState::WaitingCache,
                ModelAction::CachePending { .. },
            ) => {
                self.state = OrchestratorState::WaitingCache;
            }
            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                ModelAction::DownloadStarted { total },
            ) => {
                self.state = OrchestratorState::Downloading;
                if *total > 0 {
                    self.total_bytes = *total;
                }
            }
            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                ModelAction::Progress { total, .. },
            ) => {
                self.state = OrchestratorState::Downloading;
                if *total > 0 {
                    self.total_bytes = *total;
                }
            }
            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                ModelAction::TransferCompleted { total },
            ) => {
                if *total > 0 {
                    self.total_bytes = *total;
                }
                if self.seed_policy_wants_seed() {
                    self.state = OrchestratorState::Seeding;
                } else {
                    self.state = OrchestratorState::Completed;
                    if self.protocol != DownloadProtocol::RealDebrid && self.has_external_id {
                        expected_remove_keep_files = true;
                    }
                }
            }
            (
                OrchestratorState::Seeding,
                ModelAction::SeedingProgress {
                    uploaded,
                    total,
                    elapsed,
                },
            ) => {
                self.uploaded_bytes = *uploaded;
                if *total > 0 {
                    self.total_bytes = *total;
                }
                if self.seed_done(self.uploaded_bytes, self.total_bytes, *elapsed) {
                    if self.has_external_id {
                        expected_remove_keep_files = true;
                    }
                    self.state = if self.imported {
                        OrchestratorState::Imported
                    } else {
                        OrchestratorState::Completed
                    };
                }
            }
            (OrchestratorState::Completed, ModelAction::MarkImported) => {
                self.imported = true;
                self.state = OrchestratorState::Imported;
            }
            (OrchestratorState::Seeding, ModelAction::MarkImported) => {
                self.imported = true;
                if self.seed_done(self.uploaded_bytes, self.total_bytes, 0) {
                    if self.has_external_id {
                        expected_remove_keep_files = true;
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
                ModelAction::FailInfringing,
            ) => {
                if self.protocol == DownloadProtocol::RealDebrid
                    && let Some(fallback) = self.fallback
                    && !matches!(
                        self.state,
                        OrchestratorState::Rerouted | OrchestratorState::Seeding
                    )
                {
                    self.rerouted_from = Some(DownloadProtocol::RealDebrid);
                    self.protocol = fallback;
                    self.has_external_id = false;
                    self.state = OrchestratorState::Rerouted;
                } else {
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
                | OrchestratorState::Seeding,
                ModelAction::FailMagnetConversionStalled
                | ModelAction::FailRateLimited
                | ModelAction::FailUnauthorized
                | ModelAction::FailClientError,
            ) => {
                self.state = OrchestratorState::Failed;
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
                ModelAction::Cancel { .. },
            ) => {
                self.state = OrchestratorState::Cancelled;
            }
            _ => return Err(()),
        }

        Ok(expected_remove_keep_files)
    }
}

fn to_event(action: &ModelAction, idx: usize) -> OrchestratorEvent {
    match action {
        ModelAction::BeginSubmit => OrchestratorEvent::BeginSubmit,
        ModelAction::Submitted { waiting_cache } => OrchestratorEvent::Submitted {
            external_id: format!("ext-{idx}"),
            waiting_cache: *waiting_cache,
        },
        ModelAction::CachePending { bps } => OrchestratorEvent::CachePending { progress_bps: *bps },
        ModelAction::DownloadStarted { total } => OrchestratorEvent::DownloadStarted {
            total_bytes: *total,
        },
        ModelAction::Progress { downloaded, total } => OrchestratorEvent::Progress {
            downloaded_bytes: *downloaded,
            total_bytes: *total,
        },
        ModelAction::TransferCompleted { total } => OrchestratorEvent::TransferCompleted {
            output_path: format!("/downloads/file-{idx}.mkv"),
            total_bytes: *total,
        },
        ModelAction::SeedingProgress {
            uploaded,
            total,
            elapsed,
        } => OrchestratorEvent::SeedingProgress {
            uploaded_bytes: *uploaded,
            total_bytes: *total,
            seed_elapsed_secs: *elapsed,
        },
        ModelAction::MarkImported => OrchestratorEvent::MarkImported,
        ModelAction::FailInfringing => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::Infringing {
                code: Some(35),
                detail: "infringing_file".to_owned(),
            },
        },
        ModelAction::FailMagnetConversionStalled => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::MagnetConversionStalled {
                detail: "magnet_conversion timed out".to_owned(),
            },
        },
        ModelAction::FailRateLimited => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::RateLimited {
                retry_after_secs: Some(30),
                detail: "429".to_owned(),
            },
        },
        ModelAction::FailUnauthorized => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::Unauthorized {
                detail: "401".to_owned(),
            },
        },
        ModelAction::FailClientError => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::ClientError {
                detail: "500".to_owned(),
            },
        },
        ModelAction::Cancel { delete_files } => OrchestratorEvent::Cancel {
            delete_files: *delete_files,
            reason: Some("user".to_owned()),
        },
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]

    #[test]
    fn download_state_machine_matches_independent_oracle(
        protocol in arb_protocol(),
        fallback in arb_fallback(),
        policy in arb_seeding_policy(),
        actions in prop::collection::vec(arb_action(), 1..40),
    ) {
        let mut machine = DownloadMachine::new(protocol, fallback, policy);
        let mut oracle = OracleModel::new(protocol, fallback, policy);

        for (idx, action) in actions.iter().enumerate() {
            let prev_protocol = machine.protocol();
            let event = to_event(action, idx);
            let actual = machine.apply(event);
            let expected = oracle.step(action);

            match (actual, expected) {
                (Ok(effects), Ok(expected_remove_keep_files)) => {
                    prop_assert_eq!(machine.state(), oracle.state);
                    prop_assert_eq!(machine.protocol(), oracle.protocol);
                    prop_assert_eq!(machine.rerouted_from(), oracle.rerouted_from);
                    prop_assert_eq!(machine.imported(), oracle.imported);

                    let did_remove_keep_files = effects
                        .iter()
                        .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. }));
                    prop_assert_eq!(did_remove_keep_files, expected_remove_keep_files);

                    if matches!(action, ModelAction::FailMagnetConversionStalled) {
                        prop_assert_eq!(machine.state(), OrchestratorState::Failed);
                        prop_assert_eq!(machine.protocol(), prev_protocol);
                        let emitted_submit = effects
                            .iter()
                            .any(|e| matches!(e, MachineEffect::SubmitToClient { .. }));
                        prop_assert!(!emitted_submit);
                    }
                }
                (Err(_), Err(())) => {
                    prop_assert_eq!(machine.state(), oracle.state);
                    prop_assert_eq!(machine.protocol(), oracle.protocol);
                }
                (actual, expected) => {
                    prop_assert!(
                        false,
                        "transition mismatch at step {idx} ({action:?}): actual={actual:?}, expected={expected:?}"
                    );
                }
            }
        }
    }
}
