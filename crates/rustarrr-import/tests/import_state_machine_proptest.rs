use std::path::Component;

use chrono::Utc;
use proptest::prelude::*;
use rustarrr_import::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, ImportState, JellyfinProviderId,
    MediaNaming, PackImportEffect, PackImportEvent, PackImportMachine, PackImportState,
    RecoveryObservation, jellyfin_relative_path_with_provider_id,
};
use rustarrr_store::{ImportJournalRecord, MediaTarget};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestState {
    Absent,
    OlderOtherFile,
    OlderIdenticalBytes,
    VerifiedThisJob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageState {
    Absent,
    ForeignFile,
    OwnedMatching,
    OwnedCorrupt,
}

#[derive(Debug, Clone)]
struct PhysicalWorld {
    source_exists: bool,
    stage: StageState,
    dest: DestState,
    db_has_older_record: bool,
    db_committed_this_job: bool,
    replace_existing: bool,
    is_hardlink_mode: bool,
    source_size: u64,
    source_crc: u32,
    durable_journal: ImportJournalRecord,
}

impl PhysicalWorld {
    fn stage_exists(&self) -> bool {
        self.stage != StageState::Absent
    }

    fn has_owned_stage(&self) -> bool {
        matches!(
            self.stage,
            StageState::OwnedMatching | StageState::OwnedCorrupt
        )
    }

    fn observation(&self) -> RecoveryObservation {
        let dest_exists = self.dest != DestState::Absent;
        let dest_verified_this_job = match self.dest {
            DestState::VerifiedThisJob => true,
            DestState::OlderIdenticalBytes => !self.stage_exists(),
            DestState::Absent | DestState::OlderOtherFile => false,
        };
        RecoveryObservation {
            stage_exists: self.stage_exists(),
            dest_exists,
            dest_verified_this_job,
            db_committed_this_job: self.db_committed_this_job,
        }
    }

    fn apply_effects(
        &mut self,
        machine: &mut ImportMachine,
        effects: &[ImportEffect],
        now: chrono::DateTime<Utc>,
    ) -> Result<(), String> {
        for effect in effects {
            self.apply_one_effect(machine, effect)?;
            if matches!(effect, ImportEffect::CleanupStageFile)
                && matches!(
                    machine.state,
                    ImportState::Aborting { .. } | ImportState::RollingBack { .. }
                )
            {
                let fin_effects = machine
                    .transition(ImportEvent::CleanupComplete, now)
                    .map_err(|e| format!("CleanupComplete failed: {e}"))?;
                for fin in &fin_effects {
                    self.apply_one_effect(machine, fin)?;
                }
            }
        }
        Ok(())
    }

    fn apply_one_effect(
        &mut self,
        machine: &ImportMachine,
        effect: &ImportEffect,
    ) -> Result<(), String> {
        match effect {
            ImportEffect::ResumeDbCommitAndCleanup => {
                if self.dest != DestState::VerifiedThisJob {
                    return Err(
                        "ResumeDbCommitAndCleanup emitted without verified destination".to_owned(),
                    );
                }
                self.db_committed_this_job = true;
                if !self.is_hardlink_mode {
                    self.source_exists = false;
                }
            }
            ImportEffect::CleanupStageFile => {
                if self.stage == StageState::ForeignFile {
                    return Err("CleanupStageFile attempted to delete foreign stage".to_owned());
                }
                self.stage = StageState::Absent;
            }
            ImportEffect::CleanupSourceIfMove => {
                if self.is_hardlink_mode {
                    return Err("CleanupSourceIfMove emitted in hardlink mode".to_owned());
                }
                if self.dest != DestState::VerifiedThisJob {
                    return Err(
                        "CleanupSourceIfMove emitted without verified destination copy".to_owned(),
                    );
                }
                if !self.db_committed_this_job {
                    return Err(
                        "CleanupSourceIfMove emitted without DB commit for this job".to_owned()
                    );
                }
                self.source_exists = false;
            }
            ImportEffect::PersistJournal => {
                self.durable_journal = machine.to_journal();
            }
        }
        Ok(())
    }

    fn can_publish(&self) -> bool {
        self.stage == StageState::OwnedMatching
            && (self.dest == DestState::Absent || self.replace_existing)
    }

    fn check_invariants(&self) -> Result<(), String> {
        if !(self.source_exists || self.dest == DestState::VerifiedThisJob) {
            return Err(format!(
                "DATA LOSS: neither source nor verified destination exists: {self:?}"
            ));
        }
        if self.is_hardlink_mode && !self.source_exists {
            return Err(format!(
                "HARDLINK VIOLATION: source deleted in hardlink mode: {self:?}"
            ));
        }
        if !self.source_exists && !self.db_committed_this_job {
            return Err(format!(
                "UNCOMMITTED SOURCE DELETE: source gone before DB commit for this job: {self:?}"
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
enum ScenarioStep {
    BeginStaging {
        crash_before_acquire: bool,
    },
    FinishStaging {
        corrupt_stage: bool,
    },
    RunVerify {
        bit_flip_size: bool,
        bit_flip_crc: bool,
    },
    CompleteCommit,
    CrashBeforeRename,
    CrashMidRecovery {
        effects_before_crash: usize,
        crash_before_final_persist: bool,
    },
    CrashAfterRenameBeforeDbCommit,
    CrashAfterDbCommitBeforeSourceCleanup,
    StepFailed,
    RecoverDirect,
}

fn arb_step() -> impl Strategy<Value = ScenarioStep> {
    prop_oneof![
        any::<bool>().prop_map(|crash_before_acquire| ScenarioStep::BeginStaging {
            crash_before_acquire
        }),
        any::<bool>().prop_map(|corrupt_stage| ScenarioStep::FinishStaging { corrupt_stage }),
        (any::<bool>(), any::<bool>()).prop_map(|(bit_flip_size, bit_flip_crc)| {
            ScenarioStep::RunVerify {
                bit_flip_size,
                bit_flip_crc,
            }
        }),
        Just(ScenarioStep::CompleteCommit),
        Just(ScenarioStep::CrashBeforeRename),
        (0usize..4, any::<bool>()).prop_map(
            |(effects_before_crash, crash_before_final_persist)| {
                ScenarioStep::CrashMidRecovery {
                    effects_before_crash,
                    crash_before_final_persist,
                }
            }
        ),
        Just(ScenarioStep::CrashAfterRenameBeforeDbCommit),
        Just(ScenarioStep::CrashAfterDbCommitBeforeSourceCleanup),
        Just(ScenarioStep::StepFailed),
        Just(ScenarioStep::RecoverDirect),
    ]
}

fn arb_mode() -> impl Strategy<Value = (ImportMode, bool)> {
    prop_oneof![
        Just((ImportMode::MoveAndRemove, false)),
        Just((
            ImportMode::Hardlink {
                allow_copy_fallback: false,
            },
            true
        )),
        Just((
            ImportMode::Hardlink {
                allow_copy_fallback: true,
            },
            true
        )),
    ]
}

fn arb_initial_dest() -> impl Strategy<Value = DestState> {
    prop_oneof![
        Just(DestState::Absent),
        Just(DestState::OlderOtherFile),
        Just(DestState::OlderIdenticalBytes),
    ]
}

fn arb_initial_stage() -> impl Strategy<Value = StageState> {
    prop_oneof![Just(StageState::Absent), Just(StageState::ForeignFile),]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn import_state_machine_preserves_physical_copy_and_ownership_invariants(
        (mode, is_hardlink_mode) in arb_mode(),
        source_size in 1u64..1_000_000,
        source_crc in any::<u32>(),
        initial_dest in arb_initial_dest(),
        initial_stage in arb_initial_stage(),
        db_has_older_record in any::<bool>(),
        replace_existing in any::<bool>(),
        steps in prop::collection::vec(arb_step(), 1..30),
    ) {
        let now = Utc::now();
        let mut machine = ImportMachine::planned(
            "job-inv".to_owned(),
            MediaTarget::Title { id: "t-inv".to_owned() },
            Some("dl-inv".to_owned()),
            "mf-inv".to_owned(),
            "/downloads/film.mkv".to_owned(),
            "/library/Film/.rustarrr-stage.job-inv.part".to_owned(),
            "/library/Film/Film.mkv".to_owned(),
            mode,
            vec!["eng".to_owned()],
            now,
        );

        let initial_journal = machine.to_journal();
        let mut world = PhysicalWorld {
            source_exists: true,
            stage: initial_stage,
            dest: initial_dest,
            db_has_older_record,
            db_committed_this_job: false,
            replace_existing,
            is_hardlink_mode,
            source_size,
            source_crc,
            durable_journal: initial_journal,
        };

        for step in steps {
            let was_terminal = machine.state.is_terminal();
            let prev_state = machine.state.clone();
            let prev_dest = world.dest;

            match step {
                ScenarioStep::BeginStaging {
                    crash_before_acquire,
                } => {
                    if !matches!(machine.state, ImportState::Planned)
                        || world.stage != StageState::ForeignFile
                    {
                        let expect_ok = matches!(machine.state, ImportState::Planned);
                        let res = machine.transition(
                            ImportEvent::BeginStaging {
                                source_size_bytes: world.source_size,
                                source_crc32: world.source_crc,
                            },
                            now,
                        );
                        prop_assert_eq!(res.is_ok(), expect_ok);
                        if let Ok(effects) = res {
                            world
                                .apply_effects(&mut machine, &effects, now)
                                .map_err(TestCaseError::fail)?;
                            if !crash_before_acquire {
                                world.stage = StageState::OwnedMatching;
                            }
                        }
                    }
                }
                ScenarioStep::FinishStaging { corrupt_stage } => {
                    let expect_ok = matches!(machine.state, ImportState::Staging { .. });
                    if expect_ok {
                        world.stage = if corrupt_stage {
                            StageState::OwnedCorrupt
                        } else {
                            StageState::OwnedMatching
                        };
                    }
                    let res = machine.transition(ImportEvent::Staged, now);
                    prop_assert_eq!(res.is_ok(), expect_ok);
                    if let Ok(effects) = res {
                        world
                            .apply_effects(&mut machine, &effects, now)
                            .map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::RunVerify {
                    bit_flip_size,
                    bit_flip_crc,
                } => {
                    let expect_ok = matches!(machine.state, ImportState::Verifying { .. });
                    let corrupted = world.stage != StageState::OwnedMatching
                        || bit_flip_size
                        || bit_flip_crc;
                    let staged_size = if corrupted && bit_flip_size {
                        world.source_size.wrapping_add(1)
                    } else {
                        world.source_size
                    };
                    let staged_crc = if corrupted
                        && (bit_flip_crc || world.stage != StageState::OwnedMatching)
                    {
                        world.source_crc ^ 0xdead_beef
                    } else {
                        world.source_crc
                    };
                    let res = machine.transition(
                        ImportEvent::Verified {
                            staged_size_bytes: staged_size,
                            staged_crc32: staged_crc,
                        },
                        now,
                    );
                    prop_assert_eq!(res.is_ok(), expect_ok);
                    if let Ok(effects) = res {
                        if corrupted {
                            let is_aborting = matches!(machine.state, ImportState::Aborting { .. });
                            prop_assert!(is_aborting);
                        }
                        world
                            .apply_effects(&mut machine, &effects, now)
                            .map_err(TestCaseError::fail)?;
                        if corrupted {
                            let is_failed = matches!(machine.state, ImportState::Failed { .. });
                            prop_assert!(is_failed);
                            prop_assert!(!world.has_owned_stage());
                        }
                    }
                }
                ScenarioStep::CompleteCommit => {
                    let expect_ok = matches!(machine.state, ImportState::Committing { .. });
                    if expect_ok {
                        if world.can_publish() {
                            world.stage = StageState::Absent;
                            world.dest = DestState::VerifiedThisJob;
                            world.db_committed_this_job = true;
                            if !world.is_hardlink_mode {
                                world.source_exists = false;
                            }
                            let effects = machine
                                .transition(ImportEvent::Committed, now)
                                .expect("Committed from Committing");
                            world
                                .apply_effects(&mut machine, &effects, now)
                                .map_err(TestCaseError::fail)?;
                        } else {
                            let fail_effects = machine
                                .transition(
                                    ImportEvent::StepFailed {
                                        reason: "destination already exists".to_owned(),
                                        stage_owned: world.has_owned_stage(),
                                    },
                                    now,
                                )
                                .expect("StepFailed from Committing");
                            world
                                .apply_effects(&mut machine, &fail_effects, now)
                                .map_err(TestCaseError::fail)?;
                        }
                    } else {
                        prop_assert!(machine.transition(ImportEvent::Committed, now).is_err());
                    }
                }
                ScenarioStep::CrashBeforeRename => {
                    let obs = world.observation();
                    let effects = machine
                        .transition(ImportEvent::Recover(obs), now)
                        .expect("Recover is valid in all states");
                    if matches!(prev_state, ImportState::Committing { .. })
                        && prev_dest != DestState::Absent
                    {
                        prop_assert!(!effects.contains(&ImportEffect::CleanupSourceIfMove));
                        prop_assert!(!effects.contains(&ImportEffect::ResumeDbCommitAndCleanup));
                    }
                    world
                        .apply_effects(&mut machine, &effects, now)
                        .map_err(TestCaseError::fail)?;
                    prop_assert!(!world.has_owned_stage());
                    prop_assert!(machine.state.is_terminal());
                }
                ScenarioStep::CrashMidRecovery {
                    effects_before_crash,
                    crash_before_final_persist,
                } => {
                    machine = ImportMachine::from_journal(world.durable_journal.clone());
                    let obs = world.observation();
                    let effects = machine
                        .transition(ImportEvent::Recover(obs), now)
                        .expect("Recover is valid in all states");
                    for effect in effects.iter().take(effects_before_crash) {
                        world
                            .apply_one_effect(&machine, effect)
                            .map_err(TestCaseError::fail)?;
                        if matches!(effect, ImportEffect::CleanupStageFile)
                            && !crash_before_final_persist
                            && matches!(
                                machine.state,
                                ImportState::Aborting { .. } | ImportState::RollingBack { .. }
                            )
                        {
                            let fin_effects = machine
                                .transition(ImportEvent::CleanupComplete, now)
                                .expect("CleanupComplete");
                            for fin in &fin_effects {
                                world
                                    .apply_one_effect(&machine, fin)
                                    .map_err(TestCaseError::fail)?;
                            }
                        }
                    }
                    machine = ImportMachine::from_journal(world.durable_journal.clone());
                    let obs2 = world.observation();
                    let effects2 = machine
                        .transition(ImportEvent::Recover(obs2), now)
                        .expect("second recovery valid");
                    world
                        .apply_effects(&mut machine, &effects2, now)
                        .map_err(TestCaseError::fail)?;
                    if effects2.contains(&ImportEffect::ResumeDbCommitAndCleanup) {
                        let fin = machine
                            .transition(ImportEvent::Committed, now)
                            .expect("commit after resume");
                        world
                            .apply_effects(&mut machine, &fin, now)
                            .map_err(TestCaseError::fail)?;
                    }
                    prop_assert!(!world.has_owned_stage());
                    prop_assert!(machine.state.is_terminal());
                }
                ScenarioStep::CrashAfterRenameBeforeDbCommit => {
                    let in_commit_window = matches!(machine.state, ImportState::Committing { .. })
                        && world.can_publish();
                    if in_commit_window {
                        world.stage = StageState::Absent;
                        world.dest = DestState::VerifiedThisJob;
                    }
                    let obs = world.observation();
                    let effects = machine
                        .transition(ImportEvent::Recover(obs), now)
                        .expect("Recover is valid in all states");
                    if in_commit_window {
                        prop_assert!(effects.contains(&ImportEffect::ResumeDbCommitAndCleanup));
                    }
                    world
                        .apply_effects(&mut machine, &effects, now)
                        .map_err(TestCaseError::fail)?;
                    if effects.contains(&ImportEffect::ResumeDbCommitAndCleanup) {
                        let fin = machine
                            .transition(ImportEvent::Committed, now)
                            .expect("commit after resume");
                        world
                            .apply_effects(&mut machine, &fin, now)
                            .map_err(TestCaseError::fail)?;
                    }
                    prop_assert!(!world.has_owned_stage());
                    prop_assert!(machine.state.is_terminal());
                }
                ScenarioStep::CrashAfterDbCommitBeforeSourceCleanup => {
                    let in_commit_window = matches!(machine.state, ImportState::Committing { .. })
                        && world.can_publish();
                    if in_commit_window {
                        world.stage = StageState::Absent;
                        world.dest = DestState::VerifiedThisJob;
                        world.db_committed_this_job = true;
                    }
                    let obs = world.observation();
                    let effects = machine
                        .transition(ImportEvent::Recover(obs), now)
                        .expect("Recover is valid in all states");
                    if in_commit_window {
                        prop_assert_eq!(
                            effects.contains(&ImportEffect::CleanupSourceIfMove),
                            !world.is_hardlink_mode
                        );
                        let is_committed = matches!(machine.state, ImportState::Committed { .. });
                        prop_assert!(is_committed);
                    }
                    world
                        .apply_effects(&mut machine, &effects, now)
                        .map_err(TestCaseError::fail)?;
                    prop_assert!(!world.has_owned_stage());
                    prop_assert!(machine.state.is_terminal());
                }
                ScenarioStep::StepFailed => {
                    let expect_ok = matches!(
                        machine.state,
                        ImportState::Planned
                            | ImportState::Staging { .. }
                            | ImportState::Verifying { .. }
                            | ImportState::Committing { .. }
                    );
                    let res = machine.transition(
                        ImportEvent::StepFailed {
                            reason: "simulated step failure".to_owned(),
                            stage_owned: world.has_owned_stage(),
                        },
                        now,
                    );
                    prop_assert_eq!(res.is_ok(), expect_ok);
                    if let Ok(effects) = res {
                        world
                            .apply_effects(&mut machine, &effects, now)
                            .map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::RecoverDirect => {
                    let obs = world.observation();
                    let effects = machine
                        .transition(ImportEvent::Recover(obs), now)
                        .expect("Recover is valid in all states");
                    world
                        .apply_effects(&mut machine, &effects, now)
                        .map_err(TestCaseError::fail)?;
                    if effects.contains(&ImportEffect::ResumeDbCommitAndCleanup) {
                        let fin = machine
                            .transition(ImportEvent::Committed, now)
                            .expect("commit after resume");
                        world
                            .apply_effects(&mut machine, &fin, now)
                            .map_err(TestCaseError::fail)?;
                    }
                    prop_assert!(!world.has_owned_stage());
                    prop_assert!(machine.state.is_terminal());
                }
            }

            if initial_stage == StageState::ForeignFile {
                prop_assert_eq!(world.stage, StageState::ForeignFile);
                let delete_would_touch_stage = matches!(
                    machine.state,
                    ImportState::Staging { .. }
                        | ImportState::Verifying { .. }
                        | ImportState::Committing { .. }
                        | ImportState::Aborting { .. }
                        | ImportState::RollingBack { .. }
                );
                prop_assert!(
                    !delete_would_touch_stage,
                    "foreign stage must never enter a state where deletion removes it: {:?}",
                    machine.state
                );
            }
            if was_terminal {
                prop_assert_eq!(&machine.state, &prev_state);
            }
            if matches!(
                prev_dest,
                DestState::OlderOtherFile | DestState::OlderIdenticalBytes
            ) && !world.replace_existing
            {
                prop_assert_eq!(world.dest, prev_dest);
            }
            if world.db_has_older_record && !world.db_committed_this_job {
                prop_assert!(world.source_exists);
            }

            world.check_invariants().map_err(TestCaseError::fail)?;

            let roundtripped = ImportMachine::from_journal(machine.to_journal());
            prop_assert_eq!(
                roundtripped.state.journal_state(),
                machine.state.journal_state()
            );
            prop_assert_eq!(roundtripped.mode, machine.mode);
        }

        if machine.state.is_terminal() {
            let second_recovery = machine
                .transition(ImportEvent::Recover(world.observation()), now)
                .expect("terminal recovery is idempotent");
            prop_assert!(second_recovery.is_empty());
        }
    }

    #[test]
    fn jellyfin_provider_id_naming_sanitizes_and_prevents_traversal(
        raw_title in ".*{0,40}",
        year in prop::option::of(1900u16..2100u16),
        is_movie in any::<bool>(),
        season in 0u32..50u32,
        episodes in prop::collection::vec(1u32..100u32, 0..4),
        provider in prop_oneof![
            Just(None),
            any::<u64>().prop_map(|id| Some(JellyfinProviderId::Tmdb(id))),
            any::<u64>().prop_map(|id| Some(JellyfinProviderId::Tvdb(id))),
            ".*{0,24}".prop_map(|raw| Some(JellyfinProviderId::Imdb(raw))),
            (1u64..99_999_999u64).prop_map(|n| Some(JellyfinProviderId::Imdb(format!("tt{n:07}")))),
        ],
    ) {
        let naming = if is_movie {
            MediaNaming::Movie {
                title: raw_title,
                year,
            }
        } else {
            MediaNaming::Episode {
                show: raw_title,
                season,
                episodes,
            }
        };

        let expected_tag: Option<Result<String, ()>> = provider.as_ref().map(|pid| match pid {
            JellyfinProviderId::Tmdb(id) if *id > 0 => Ok(format!("[tmdbid-{id}]")),
            JellyfinProviderId::Tvdb(id) if *id > 0 => Ok(format!("[tvdbid-{id}]")),
            JellyfinProviderId::Imdb(raw)
                if (9..=14).contains(&raw.len())
                    && raw.as_bytes()[..2].eq_ignore_ascii_case(b"tt")
                    && raw[2..].bytes().all(|b| b.is_ascii_digit())
                    && raw[2..].bytes().any(|b| b != b'0') =>
            {
                Ok(format!("[imdbid-tt{}]", &raw[2..]))
            }
            _ => Err(()),
        });

        let result = jellyfin_relative_path_with_provider_id(&naming, provider.as_ref(), "mkv");
        if matches!(expected_tag, Some(Err(()))) {
            prop_assert!(result.is_err());
        }
        if let Ok(path) = result {
            prop_assert!(path.is_relative());
            let components: Vec<_> = path.components().collect();
            let expected_depth = if is_movie { 2 } else { 3 };
            prop_assert_eq!(components.len(), expected_depth);
            for comp in &components {
                prop_assert!(matches!(comp, Component::Normal(_)));
            }
            if let Some(Ok(tag)) = expected_tag {
                let expected_suffix = format!(" {tag}");
                let top_dir = components[0].as_os_str().to_string_lossy();
                prop_assert!(top_dir.ends_with(&expected_suffix));
            }
        }
    }

    #[test]
    fn pack_import_machine_enforces_deferred_cleanup_and_single_rescan_invariants(
        (mode, is_hardlink_mode) in arb_mode(),
        total_items in 0usize..8usize,
        events in prop::collection::vec(
            prop_oneof![
                (0usize..8usize).prop_map(|n| PackImportEvent::ValidationSucceeded { total_items: n }),
                Just(PackImportEvent::ValidationFailed { reason: "invalid".to_owned() }),
                (0usize..8usize).prop_map(|index| PackImportEvent::ItemCommitted { index }),
                (0usize..8usize).prop_map(|index| PackImportEvent::ItemFailed {
                    index,
                    reason: "failed".to_owned(),
                }),
                Just(PackImportEvent::RescanFinished),
                Just(PackImportEvent::SourcesCleaned),
                (1usize..8usize).prop_map(|remaining_sources| PackImportEvent::SourceCleanupFailed {
                    remaining_sources,
                    reason: "io failure".to_owned(),
                }),
                Just(PackImportEvent::RetrySourceCleanup),
            ],
            1..30,
        ),
    ) {
        let mut machine = PackImportMachine::new(mode);
        let mut model_state = PackImportState::Validating;
        let mut expected_total = 0usize;
        let mut any_item_or_validation_failed = false;
        let mut rescan_count = 0usize;
        let mut cleanup_attempts = 0usize;

        let mut all_events = vec![PackImportEvent::ValidationSucceeded { total_items }];
        all_events.extend(events);

        for event in all_events {
            let expected: Result<(PackImportState, Vec<PackImportEffect>), ()> =
                match (&model_state, &event) {
                    (
                        PackImportState::Validating,
                        PackImportEvent::ValidationSucceeded { total_items: n },
                    ) if *n > 0 => Ok((
                        PackImportState::CommittingItems {
                            next_index: 0,
                            total_items: *n,
                            committed_count: 0,
                        },
                        vec![PackImportEffect::CommitItem { index: 0 }],
                    )),
                    (
                        PackImportState::Validating,
                        PackImportEvent::ValidationFailed { reason },
                    ) => Ok((
                        PackImportState::Rejected {
                            reason: reason.clone(),
                        },
                        Vec::new(),
                    )),
                    (
                        PackImportState::CommittingItems {
                            next_index,
                            total_items: total,
                            committed_count,
                        },
                        PackImportEvent::ItemCommitted { index },
                    ) if index == next_index => {
                        let next_committed = committed_count + 1;
                        if next_committed < *total {
                            Ok((
                                PackImportState::CommittingItems {
                                    next_index: next_committed,
                                    total_items: *total,
                                    committed_count: next_committed,
                                },
                                vec![PackImportEffect::CommitItem {
                                    index: next_committed,
                                }],
                            ))
                        } else {
                            Ok((
                                PackImportState::RescanningMediaServer {
                                    committed_count: next_committed,
                                },
                                vec![PackImportEffect::RescanConsolidatedDirectories],
                            ))
                        }
                    }
                    (
                        PackImportState::CommittingItems {
                            next_index,
                            committed_count,
                            ..
                        },
                        PackImportEvent::ItemFailed { index, reason },
                    ) if index == next_index => Ok((
                        PackImportState::PartiallyFailed {
                            committed_count: *committed_count,
                            failed_index: *index,
                            reason: reason.clone(),
                        },
                        Vec::new(),
                    )),
                    (
                        PackImportState::RescanningMediaServer { committed_count },
                        PackImportEvent::RescanFinished,
                    ) => {
                        if !is_hardlink_mode {
                            Ok((
                                PackImportState::FinalizingSources {
                                    committed_count: *committed_count,
                                },
                                vec![PackImportEffect::CleanupPackSources],
                            ))
                        } else {
                            Ok((
                                PackImportState::Completed {
                                    committed_count: *committed_count,
                                    source_cleaned: false,
                                },
                                Vec::new(),
                            ))
                        }
                    }
                    (
                        PackImportState::FinalizingSources { committed_count },
                        PackImportEvent::SourcesCleaned,
                    ) => Ok((
                        PackImportState::Completed {
                            committed_count: *committed_count,
                            source_cleaned: true,
                        },
                        Vec::new(),
                    )),
                    (
                        PackImportState::FinalizingSources { committed_count },
                        PackImportEvent::SourceCleanupFailed {
                            remaining_sources,
                            reason,
                        },
                    ) => Ok((
                        PackImportState::CleanupFailed {
                            committed_count: *committed_count,
                            remaining_sources: *remaining_sources,
                            reason: reason.clone(),
                        },
                        Vec::new(),
                    )),
                    (
                        PackImportState::CleanupFailed {
                            committed_count, ..
                        },
                        PackImportEvent::RetrySourceCleanup,
                    ) => Ok((
                        PackImportState::FinalizingSources {
                            committed_count: *committed_count,
                        },
                        vec![PackImportEffect::CleanupPackSources],
                    )),
                    _ => Err(()),
                };

            let actual = machine.transition(event.clone());
            match (expected, actual) {
                (Ok((next_state, expected_effects)), Ok(actual_effects)) => {
                    prop_assert_eq!(&actual_effects, &expected_effects);
                    prop_assert_eq!(&machine.state, &next_state);
                    model_state = next_state;

                    match &event {
                        PackImportEvent::ValidationSucceeded { total_items: n } => {
                            expected_total = *n;
                        }
                        PackImportEvent::ValidationFailed { .. }
                        | PackImportEvent::ItemFailed { .. } => {
                            any_item_or_validation_failed = true;
                        }
                        _ => {}
                    }
                    for effect in &actual_effects {
                        match effect {
                            PackImportEffect::CommitItem { index } => {
                                prop_assert!(!any_item_or_validation_failed);
                                prop_assert!(*index < expected_total);
                            }
                            PackImportEffect::RescanConsolidatedDirectories => {
                                rescan_count += 1;
                                prop_assert!(!any_item_or_validation_failed);
                                prop_assert_eq!(rescan_count, 1);
                            }
                            PackImportEffect::CleanupPackSources => {
                                cleanup_attempts += 1;
                                prop_assert!(!any_item_or_validation_failed);
                                prop_assert!(!is_hardlink_mode);
                                prop_assert_eq!(rescan_count, 1);
                            }
                        }
                    }
                }
                (Err(()), Err(_)) => {
                    prop_assert_eq!(&machine.state, &model_state);
                }
                (expected_res, actual_res) => {
                    prop_assert!(
                        false,
                        "model/implementation mismatch on event {event:?}: expected {expected_res:?}, got {actual_res:?}"
                    );
                }
            }
        }

        if any_item_or_validation_failed {
            prop_assert_eq!(cleanup_attempts, 0);
            prop_assert_eq!(rescan_count, 0);
        }
        if is_hardlink_mode {
            prop_assert_eq!(cleanup_attempts, 0);
        }
    }
}
