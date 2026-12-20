use proptest::prelude::*;
use rustarrr_domain::DownloadProtocol;
use rustarrr_download::{
    DownloadFailureCause, DownloadMachine, MachineEffect, OrchestratorEvent, OrchestratorState,
    SeedingPolicy,
};

#[derive(Debug, Clone)]
enum StepAction {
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

fn arb_action() -> impl Strategy<Value = StepAction> {
    prop_oneof![
        Just(StepAction::BeginSubmit),
        any::<bool>().prop_map(|waiting_cache| StepAction::Submitted { waiting_cache }),
        prop::option::of(0u16..=10_000).prop_map(|bps| StepAction::CachePending { bps }),
        (1u64..=10_000).prop_map(|total| StepAction::DownloadStarted { total }),
        (0u64..=10_000, 1u64..=10_000)
            .prop_map(|(downloaded, total)| StepAction::Progress { downloaded, total }),
        (1u64..=10_000).prop_map(|total| StepAction::TransferCompleted { total }),
        (0u64..=30_000, 1u64..=10_000, 0u64..=7_200).prop_map(|(uploaded, total, elapsed)| {
            StepAction::SeedingProgress {
                uploaded,
                total,
                elapsed,
            }
        }),
        Just(StepAction::MarkImported),
        Just(StepAction::FailInfringing),
        Just(StepAction::FailMagnetConversionStalled),
        Just(StepAction::FailRateLimited),
        Just(StepAction::FailUnauthorized),
        Just(StepAction::FailClientError),
        any::<bool>().prop_map(|delete_files| StepAction::Cancel { delete_files }),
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
            },
        ),
    ]
}

fn to_event(action: &StepAction, idx: usize) -> OrchestratorEvent {
    match action {
        StepAction::BeginSubmit => OrchestratorEvent::BeginSubmit,
        StepAction::Submitted { waiting_cache } => OrchestratorEvent::Submitted {
            external_id: format!("ext-{idx}"),
            waiting_cache: *waiting_cache,
        },
        StepAction::CachePending { bps } => OrchestratorEvent::CachePending { progress_bps: *bps },
        StepAction::DownloadStarted { total } => OrchestratorEvent::DownloadStarted {
            total_bytes: *total,
        },
        StepAction::Progress { downloaded, total } => OrchestratorEvent::Progress {
            downloaded_bytes: *downloaded,
            total_bytes: *total,
        },
        StepAction::TransferCompleted { total } => OrchestratorEvent::TransferCompleted {
            output_path: format!("/downloads/file-{idx}.mkv"),
            total_bytes: *total,
        },
        StepAction::SeedingProgress {
            uploaded,
            total,
            elapsed,
        } => OrchestratorEvent::SeedingProgress {
            uploaded_bytes: *uploaded,
            total_bytes: *total,
            seed_elapsed_secs: *elapsed,
        },
        StepAction::MarkImported => OrchestratorEvent::MarkImported,
        StepAction::FailInfringing => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::Infringing {
                code: Some(35),
                detail: "infringing_file".to_owned(),
            },
        },
        StepAction::FailMagnetConversionStalled => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::MagnetConversionStalled {
                detail: "magnet_conversion timed out".to_owned(),
            },
        },
        StepAction::FailRateLimited => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::RateLimited {
                retry_after_secs: Some(30),
                detail: "429".to_owned(),
            },
        },
        StepAction::FailUnauthorized => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::Unauthorized {
                detail: "401".to_owned(),
            },
        },
        StepAction::FailClientError => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::ClientError {
                detail: "500".to_owned(),
            },
        },
        StepAction::Cancel { delete_files } => OrchestratorEvent::Cancel {
            delete_files: *delete_files,
            reason: Some("user".to_owned()),
        },
    }
}

fn is_terminal_spec(state: OrchestratorState) -> bool {
    matches!(
        state,
        OrchestratorState::Failed | OrchestratorState::Cancelled | OrchestratorState::Imported
    )
}

fn is_pre_completion_active(state: OrchestratorState) -> bool {
    matches!(
        state,
        OrchestratorState::Queued
            | OrchestratorState::Submitting
            | OrchestratorState::Active
            | OrchestratorState::WaitingCache
            | OrchestratorState::Downloading
    )
}

fn spec_accepts(state: OrchestratorState, action: &StepAction) -> bool {
    if is_terminal_spec(state) {
        return false;
    }
    matches!(
        (state, action),
        (
            OrchestratorState::Queued | OrchestratorState::Rerouted,
            StepAction::BeginSubmit
        ) | (
            OrchestratorState::Submitting | OrchestratorState::Rerouted,
            StepAction::Submitted { .. },
        ) | (
            OrchestratorState::Active | OrchestratorState::WaitingCache,
            StepAction::CachePending { .. },
        ) | (
            OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
            StepAction::DownloadStarted { .. }
                | StepAction::Progress { .. }
                | StepAction::TransferCompleted { .. },
        ) | (
            OrchestratorState::Seeding,
            StepAction::SeedingProgress { .. }
        ) | (
            OrchestratorState::Completed | OrchestratorState::Seeding,
            StepAction::MarkImported,
        ) | (
            OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Seeding,
            StepAction::FailInfringing
                | StepAction::FailMagnetConversionStalled
                | StepAction::FailRateLimited
                | StepAction::FailUnauthorized
                | StepAction::FailClientError,
        ) | (_, StepAction::Cancel { .. })
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn download_state_machine_holds_independent_safety_and_routing_invariants(
        initial_protocol in arb_protocol(),
        fallback in arb_fallback(),
        policy in arb_seeding_policy(),
        actions in prop::collection::vec(arb_action(), 1..45),
    ) {
        let mut machine = DownloadMachine::new(initial_protocol, fallback, policy);
        let mut reroute_count = 0usize;

        for (idx, action) in actions.iter().enumerate() {
            let before_state = machine.state();
            let before_protocol = machine.protocol();
            let before_ext_id = machine.external_id().map(str::to_owned);
            let before_imported = machine.imported();
            let before_rerouted_from = machine.rerouted_from();

            let expected_ok = spec_accepts(before_state, action);
            let result = machine.apply(to_event(action, idx));
            prop_assert_eq!(
                result.is_ok(),
                expected_ok,
                "step {}: state={:?}, action={:?}, result={:?}",
                idx,
                before_state,
                action,
                result
            );

            if !expected_ok {
                prop_assert_eq!(machine.state(), before_state);
                prop_assert_eq!(machine.protocol(), before_protocol);
                prop_assert_eq!(machine.external_id().map(str::to_owned), before_ext_id);
                continue;
            }

            let effects = result.unwrap();
            let after_state = machine.state();
            let after_protocol = machine.protocol();

            if after_state == OrchestratorState::Rerouted {
                reroute_count += 1;
                prop_assert_eq!(reroute_count, 1, "download must reroute at most once");
                prop_assert_eq!(before_protocol, DownloadProtocol::RealDebrid);
                prop_assert!(matches!(action, StepAction::FailInfringing));
                prop_assert_eq!(Some(after_protocol), fallback);
                prop_assert_eq!(machine.rerouted_from(), Some(DownloadProtocol::RealDebrid));
                prop_assert!(machine.external_id().is_none());
                let submitted_fallback = effects.iter().any(|e| {
                    matches!(e, MachineEffect::SubmitToClient { protocol } if *protocol == after_protocol)
                });
                prop_assert!(submitted_fallback);
                let cleaned_rd = effects.iter().any(|e| {
                    matches!(e, MachineEffect::CleanupRemote { protocol: DownloadProtocol::RealDebrid, .. })
                });
                prop_assert_eq!(cleaned_rd, before_ext_id.is_some());
            }

            match action {
                StepAction::BeginSubmit => {
                    prop_assert_eq!(after_state, OrchestratorState::Submitting);
                }
                StepAction::Submitted { waiting_cache } => {
                    prop_assert_eq!(
                        after_state,
                        if *waiting_cache {
                            OrchestratorState::WaitingCache
                        } else {
                            OrchestratorState::Active
                        }
                    );
                    prop_assert!(machine.external_id().is_some());
                }
                StepAction::CachePending { .. } => {
                    prop_assert_eq!(after_state, OrchestratorState::WaitingCache);
                }
                StepAction::DownloadStarted { .. } | StepAction::Progress { .. } => {
                    prop_assert_eq!(after_state, OrchestratorState::Downloading);
                }
                StepAction::FailInfringing => {
                    if before_protocol == DownloadProtocol::RealDebrid
                        && fallback.is_some()
                        && is_pre_completion_active(before_state)
                    {
                        prop_assert_eq!(after_state, OrchestratorState::Rerouted);
                    } else {
                        prop_assert_eq!(after_state, OrchestratorState::Failed);
                        prop_assert_eq!(after_protocol, before_protocol);
                    }
                }
                StepAction::FailMagnetConversionStalled
                | StepAction::FailRateLimited
                | StepAction::FailUnauthorized
                | StepAction::FailClientError => {
                    prop_assert_eq!(after_state, OrchestratorState::Failed);
                    prop_assert_eq!(after_protocol, before_protocol);
                    prop_assert_eq!(machine.rerouted_from(), before_rerouted_from);
                    let emitted_submit = effects
                        .iter()
                        .any(|e| matches!(e, MachineEffect::SubmitToClient { .. }));
                    prop_assert!(!emitted_submit);
                }
                StepAction::Cancel { delete_files } => {
                    prop_assert_eq!(after_state, OrchestratorState::Cancelled);
                    let is_cancelled_cause = matches!(
                        machine.failure_cause(),
                        Some(DownloadFailureCause::Cancelled { .. })
                    );
                    prop_assert!(is_cancelled_cause);
                    let emitted_cancel = effects.iter().any(|e| {
                        matches!(
                            e,
                            MachineEffect::CancelOnClient {
                                delete_files: df, ..
                            } if df == delete_files
                        )
                    });
                    prop_assert_eq!(emitted_cancel, before_ext_id.is_some());
                }
                StepAction::TransferCompleted { .. } => {
                    prop_assert_eq!(machine.progress_bps(), 10_000);
                    let expects_seeding = before_protocol != DownloadProtocol::RealDebrid
                        && match policy {
                            SeedingPolicy::MoveAndRemoveAtZero => false,
                            SeedingPolicy::HardlinkAndSeed {
                                target_ratio_bps,
                                max_seed_secs,
                            } => target_ratio_bps > 0 || max_seed_secs.is_some_and(|s| s > 0),
                        };
                    if expects_seeding {
                        prop_assert_eq!(after_state, OrchestratorState::Seeding);
                    } else {
                        prop_assert_eq!(after_state, OrchestratorState::Completed);
                        let removed = effects
                            .iter()
                            .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. }));
                        prop_assert_eq!(
                            removed,
                            before_protocol != DownloadProtocol::RealDebrid
                                && before_ext_id.is_some()
                        );
                    }
                }
                StepAction::MarkImported => {
                    prop_assert!(machine.imported());
                    if before_state == OrchestratorState::Completed {
                        prop_assert_eq!(after_state, OrchestratorState::Imported);
                    }
                }
                StepAction::SeedingProgress { .. } => {}
            }

            if before_imported {
                prop_assert!(machine.imported());
            }

            if matches!(policy, SeedingPolicy::MoveAndRemoveAtZero) {
                prop_assert_ne!(after_state, OrchestratorState::Seeding);
            }
        }
    }
}
