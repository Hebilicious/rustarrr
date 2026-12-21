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
    FailInvalidPayload,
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
        Just(StepAction::FailInvalidPayload),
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
        StepAction::FailInvalidPayload => OrchestratorEvent::ClientFailure {
            cause: DownloadFailureCause::InvalidPayload {
                reason: "malware trap .exe".to_owned(),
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

#[derive(Debug, Clone)]
struct IndependentModel {
    state: OrchestratorState,
    protocol: DownloadProtocol,
    fallback: Option<DownloadProtocol>,
    policy: SeedingPolicy,
    has_ext_id: bool,
    rerouted_from: Option<DownloadProtocol>,
    imported: bool,
    total_bytes: u64,
    uploaded_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ExpectedStep {
    accepted: bool,
    expect_remove_keep_files: bool,
    expect_submit_fallback: bool,
    expect_cleanup_rd: bool,
    expect_cancel_client: bool,
}

impl IndependentModel {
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
            has_ext_id: false,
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

    fn seeding_required(&self) -> bool {
        if self.protocol == DownloadProtocol::RealDebrid {
            return false;
        }
        match self.policy {
            SeedingPolicy::MoveAndRemoveAtZero => false,
            SeedingPolicy::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => target_ratio_bps > 0 || max_seed_secs.is_some_and(|secs| secs > 0),
        }
    }

    fn seeding_satisfied(&self, uploaded: u64, total: u64, elapsed: u64) -> bool {
        match self.policy {
            SeedingPolicy::MoveAndRemoveAtZero => true,
            SeedingPolicy::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => {
                let ratio_reached = target_ratio_bps == 0
                    || (total > 0
                        && u128::from(uploaded) * 10_000
                            >= u128::from(total) * u128::from(target_ratio_bps));
                let time_reached = max_seed_secs.is_some_and(|limit| elapsed >= limit);
                ratio_reached || time_reached
            }
        }
    }

    fn advance(&mut self, action: &StepAction) -> ExpectedStep {
        let mut out = ExpectedStep {
            accepted: false,
            expect_remove_keep_files: false,
            expect_submit_fallback: false,
            expect_cleanup_rd: false,
            expect_cancel_client: false,
        };
        if self.is_terminal() {
            return out;
        }

        match (self.state, action) {
            (OrchestratorState::Queued | OrchestratorState::Rerouted, StepAction::BeginSubmit) => {
                self.state = OrchestratorState::Submitting;
                out.accepted = true;
            }
            (
                OrchestratorState::Submitting | OrchestratorState::Rerouted,
                StepAction::Submitted { waiting_cache },
            ) => {
                self.has_ext_id = true;
                self.state = if *waiting_cache {
                    OrchestratorState::WaitingCache
                } else {
                    OrchestratorState::Active
                };
                out.accepted = true;
            }
            (
                OrchestratorState::Active | OrchestratorState::WaitingCache,
                StepAction::CachePending { .. },
            ) => {
                self.state = OrchestratorState::WaitingCache;
                out.accepted = true;
            }
            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                StepAction::DownloadStarted { total } | StepAction::Progress { total, .. },
            ) => {
                self.state = OrchestratorState::Downloading;
                if *total > 0 {
                    self.total_bytes = *total;
                }
                out.accepted = true;
            }
            (
                OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading,
                StepAction::TransferCompleted { total },
            ) => {
                if *total > 0 {
                    self.total_bytes = *total;
                }
                if self.seeding_required() {
                    self.state = OrchestratorState::Seeding;
                } else {
                    self.state = OrchestratorState::Completed;
                    out.expect_remove_keep_files =
                        self.protocol != DownloadProtocol::RealDebrid && self.has_ext_id;
                }
                out.accepted = true;
            }
            (
                OrchestratorState::Seeding,
                StepAction::SeedingProgress {
                    uploaded,
                    total,
                    elapsed,
                },
            ) => {
                self.uploaded_bytes = *uploaded;
                if *total > 0 {
                    self.total_bytes = *total;
                }
                if self.seeding_satisfied(self.uploaded_bytes, self.total_bytes, *elapsed) {
                    out.expect_remove_keep_files = self.has_ext_id;
                    self.state = if self.imported {
                        OrchestratorState::Imported
                    } else {
                        OrchestratorState::Completed
                    };
                }
                out.accepted = true;
            }
            (OrchestratorState::Completed, StepAction::MarkImported) => {
                self.imported = true;
                self.state = OrchestratorState::Imported;
                out.accepted = true;
            }
            (OrchestratorState::Seeding, StepAction::MarkImported) => {
                self.imported = true;
                if self.seeding_satisfied(self.uploaded_bytes, self.total_bytes, 0) {
                    out.expect_remove_keep_files = self.has_ext_id;
                    self.state = OrchestratorState::Imported;
                }
                out.accepted = true;
            }
            (
                OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Seeding,
                StepAction::FailInfringing,
            ) => {
                let can_reroute = self.protocol == DownloadProtocol::RealDebrid
                    && !matches!(
                        self.state,
                        OrchestratorState::Rerouted | OrchestratorState::Seeding
                    );
                if can_reroute && let Some(fb) = self.fallback {
                    out.expect_cleanup_rd = self.has_ext_id;
                    out.expect_submit_fallback = true;
                    self.rerouted_from = Some(DownloadProtocol::RealDebrid);
                    self.protocol = fb;
                    self.has_ext_id = false;
                    self.state = OrchestratorState::Rerouted;
                } else {
                    self.state = OrchestratorState::Failed;
                }
                out.accepted = true;
            }
            (
                OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Seeding,
                StepAction::FailInvalidPayload,
            ) => {
                if self.protocol == DownloadProtocol::RealDebrid && self.has_ext_id {
                    out.expect_cleanup_rd = true;
                    self.has_ext_id = false;
                }
                self.state = OrchestratorState::Failed;
                out.accepted = true;
            }
            (
                OrchestratorState::Queued
                | OrchestratorState::Submitting
                | OrchestratorState::Active
                | OrchestratorState::WaitingCache
                | OrchestratorState::Downloading
                | OrchestratorState::Rerouted
                | OrchestratorState::Seeding,
                StepAction::FailMagnetConversionStalled
                | StepAction::FailRateLimited
                | StepAction::FailUnauthorized
                | StepAction::FailClientError,
            ) => {
                self.state = OrchestratorState::Failed;
                out.accepted = true;
            }
            (_, StepAction::Cancel { .. }) => {
                out.expect_cancel_client = self.has_ext_id;
                self.state = OrchestratorState::Cancelled;
                out.accepted = true;
            }
            _ => {}
        }

        out
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn download_state_machine_matches_independent_model_across_full_sequences(
        initial_protocol in arb_protocol(),
        fallback in arb_fallback(),
        policy in arb_seeding_policy(),
        actions in prop::collection::vec(arb_action(), 1..45),
    ) {
        let mut machine = DownloadMachine::new(initial_protocol, fallback, policy);
        let mut model = IndependentModel::new(initial_protocol, fallback, policy);
        let mut reroute_count = 0usize;

        for (idx, action) in actions.iter().enumerate() {
            let expected = model.advance(action);
            let result = machine.apply(to_event(action, idx));

            prop_assert_eq!(
                result.is_ok(),
                expected.accepted,
                "step {}: action={:?}, expected_model_state={:?}, result={:?}",
                idx,
                action,
                model.state,
                result
            );

            prop_assert_eq!(machine.state(), model.state);
            prop_assert_eq!(machine.protocol(), model.protocol);
            prop_assert_eq!(machine.rerouted_from(), model.rerouted_from);
            prop_assert_eq!(machine.imported(), model.imported);
            prop_assert_eq!(machine.external_id().is_some(), model.has_ext_id);

            if let Ok(effects) = result {
                let emitted_remove = effects
                    .iter()
                    .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. }));
                prop_assert_eq!(emitted_remove, expected.expect_remove_keep_files);

                let emitted_cleanup_rd = effects.iter().any(|e| {
                    matches!(
                        e,
                        MachineEffect::CleanupRemote {
                            protocol: DownloadProtocol::RealDebrid,
                            ..
                        }
                    )
                });
                prop_assert_eq!(emitted_cleanup_rd, expected.expect_cleanup_rd);

                let emitted_cancel = effects
                    .iter()
                    .any(|e| matches!(e, MachineEffect::CancelOnClient { .. }));
                prop_assert_eq!(emitted_cancel, expected.expect_cancel_client);

                if expected.expect_submit_fallback {
                    reroute_count += 1;
                    prop_assert_eq!(reroute_count, 1);
                    let submitted_fb = effects.iter().any(|e| {
                        matches!(e, MachineEffect::SubmitToClient { protocol } if *protocol == model.protocol)
                    });
                    prop_assert!(submitted_fb);
                }

                if matches!(
                    action,
                    StepAction::FailMagnetConversionStalled | StepAction::FailInvalidPayload
                ) {
                    prop_assert_eq!(machine.state(), OrchestratorState::Failed);
                    let submitted = effects
                        .iter()
                        .any(|e| matches!(e, MachineEffect::SubmitToClient { .. }));
                    prop_assert!(!submitted);
                }

                if matches!(policy, SeedingPolicy::MoveAndRemoveAtZero) {
                    prop_assert_ne!(machine.state(), OrchestratorState::Seeding);
                }
            }
        }
    }

    #[test]
    fn seeding_progress_and_import_ordering_match_independent_model(
        protocol in prop_oneof![Just(DownloadProtocol::BitTorrent), Just(DownloadProtocol::QBittorrent)],
        target_ratio_bps in 1u32..=25_000,
        max_seed_secs in prop::option::of(1u64..=3_600),
        total_bytes in 100u64..=10_000,
        seeding_actions in prop::collection::vec(
            prop_oneof![
                (0u64..=35_000, 0u64..=5_000).prop_map(|(uploaded, elapsed)| StepAction::SeedingProgress {
                    uploaded,
                    total: 0,
                    elapsed,
                }),
                Just(StepAction::MarkImported),
                any::<bool>().prop_map(|delete_files| StepAction::Cancel { delete_files }),
            ],
            1..20
        ),
    ) {
        let policy = SeedingPolicy::HardlinkAndSeed {
            target_ratio_bps,
            max_seed_secs,
        };
        let mut machine = DownloadMachine::new(protocol, None, policy);
        let mut model = IndependentModel::new(protocol, None, policy);

        let prefix = [
            StepAction::BeginSubmit,
            StepAction::Submitted { waiting_cache: false },
            StepAction::TransferCompleted { total: total_bytes },
        ];
        for (i, action) in prefix.iter().enumerate() {
            let expected = model.advance(action);
            let res = machine.apply(to_event(action, i));
            prop_assert!(expected.accepted && res.is_ok());
            prop_assert_eq!(machine.state(), model.state);
        }
        prop_assert_eq!(machine.state(), OrchestratorState::Seeding);

        let spawn_seeding = || {
            let mut m = DownloadMachine::new(protocol, None, policy);
            let mut mdl = IndependentModel::new(protocol, None, policy);
            for (i, action) in prefix.iter().enumerate() {
                let exp = mdl.advance(action);
                let res = m.apply(to_event(action, i));
                assert!(exp.accepted && res.is_ok());
            }
            (m, mdl)
        };

        let exact_ratio_upload = total_bytes
            .saturating_mul(u64::from(target_ratio_bps))
            .div_ceil(10_000);
        for (uploaded, expect_done) in [
            (exact_ratio_upload.saturating_sub(1), exact_ratio_upload == 0),
            (exact_ratio_upload, true),
            (exact_ratio_upload.saturating_add(1), true),
        ] {
            let (mut m, mut mdl) = spawn_seeding();
            let act = StepAction::SeedingProgress {
                uploaded,
                total: total_bytes,
                elapsed: 0,
            };
            let exp = mdl.advance(&act);
            let effects = m.apply(to_event(&act, 100)).unwrap();
            prop_assert!(exp.accepted);
            prop_assert_eq!(m.state(), mdl.state);
            prop_assert_eq!(
                m.state() == OrchestratorState::Completed,
                expect_done
            );
            prop_assert_eq!(
                effects
                    .iter()
                    .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. })),
                expect_done
            );
        }

        if let Some(limit) = max_seed_secs {
            for (elapsed, expect_done) in [
                (limit - 1, false),
                (limit, true),
                (limit + 1, true),
            ] {
                let (mut m, mut mdl) = spawn_seeding();
                let act = StepAction::SeedingProgress {
                    uploaded: 0,
                    total: total_bytes,
                    elapsed,
                };
                let exp = mdl.advance(&act);
                let effects = m.apply(to_event(&act, 200)).unwrap();
                prop_assert!(exp.accepted);
                prop_assert_eq!(m.state(), mdl.state);
                prop_assert_eq!(
                    m.state() == OrchestratorState::Completed,
                    expect_done
                );
                prop_assert_eq!(
                    effects
                        .iter()
                        .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. })),
                    expect_done
                );
            }
        }

        let mut hit_completed_from_seeding = false;
        let mut steps: Vec<StepAction> = seeding_actions
            .into_iter()
            .map(|action| match action {
                StepAction::SeedingProgress {
                    uploaded, elapsed, ..
                } => StepAction::SeedingProgress {
                    uploaded,
                    total: total_bytes,
                    elapsed,
                },
                other => other,
            })
            .collect();
        steps.push(StepAction::SeedingProgress {
            uploaded: total_bytes.saturating_mul(u64::from(target_ratio_bps)).div_ceil(10_000) + 1,
            total: total_bytes,
            elapsed: max_seed_secs.unwrap_or(0),
        });

        for (offset, action) in steps.iter().enumerate() {
            let before_state = machine.state();
            let before_imported = machine.imported();
            let expected = model.advance(action);
            let res = machine.apply(to_event(action, offset + 10));

            prop_assert_eq!(res.is_ok(), expected.accepted);
            prop_assert_eq!(machine.state(), model.state);
            prop_assert_eq!(machine.imported(), model.imported);

            if let Ok(effects) = res {
                let removed = effects
                    .iter()
                    .any(|e| matches!(e, MachineEffect::RemoveTorrentKeepFiles { .. }));
                prop_assert_eq!(removed, expected.expect_remove_keep_files);

                let cancelled = effects
                    .iter()
                    .any(|e| matches!(e, MachineEffect::CancelOnClient { .. }));
                prop_assert_eq!(cancelled, expected.expect_cancel_client);

                if before_state == OrchestratorState::Seeding
                    && !before_imported
                    && machine.state() == OrchestratorState::Completed
                {
                    hit_completed_from_seeding = true;
                }
            }
        }

        if !model.imported && model.state != OrchestratorState::Cancelled {
            prop_assert!(hit_completed_from_seeding);
        }
    }
}
