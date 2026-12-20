use chrono::Utc;
use proptest::prelude::*;
use rustarrr_import::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, ImportState, RecoveryObservation,
};
use rustarrr_store::MediaTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DestState {
    Absent,
    OlderOtherFile,
    VerifiedThisJob,
}

#[derive(Debug, Clone)]
struct PhysicalWorld {
    source_exists: bool,
    stage_exists: bool,
    stage_matches_source: bool,
    dest: DestState,
    db_has_older_record: bool,
    db_committed_this_job: bool,
    replace_existing: bool,
    is_hardlink_mode: bool,
    source_size: u64,
    source_crc: u32,
}

impl PhysicalWorld {
    fn observation(&self) -> RecoveryObservation {
        RecoveryObservation {
            stage_exists: self.stage_exists,
            dest_exists: self.dest != DestState::Absent,
            dest_verified_this_job: self.dest == DestState::VerifiedThisJob,
            db_committed_this_job: self.db_committed_this_job,
        }
    }

    fn apply_effects(
        &mut self,
        effects: &[ImportEffect],
        corrupt_stage_on_write: bool,
    ) -> Result<(), String> {
        for effect in effects {
            match effect {
                ImportEffect::StageFile => {
                    if !self.source_exists {
                        return Err("StageFile emitted when source does not exist".to_owned());
                    }
                    self.stage_exists = true;
                    self.stage_matches_source = !corrupt_stage_on_write;
                }
                ImportEffect::VerifyStagedFile => {}
                ImportEffect::CommitAtomic => {
                    if !self.stage_exists || !self.stage_matches_source {
                        return Err(
                            "CommitAtomic emitted without verified matching stage file".to_owned()
                        );
                    }
                    if self.dest == DestState::OlderOtherFile && !self.replace_existing {
                        continue;
                    }
                    self.stage_exists = false;
                    self.dest = DestState::VerifiedThisJob;
                    self.db_committed_this_job = true;
                    if !self.is_hardlink_mode {
                        self.source_exists = false;
                    }
                }
                ImportEffect::ResumeDbCommitAndCleanup => {
                    if self.dest != DestState::VerifiedThisJob {
                        return Err(
                            "ResumeDbCommitAndCleanup emitted without verified destination"
                                .to_owned(),
                        );
                    }
                    self.db_committed_this_job = true;
                    if !self.is_hardlink_mode {
                        self.source_exists = false;
                    }
                }
                ImportEffect::CleanupStageFile => {
                    self.stage_exists = false;
                    self.stage_matches_source = false;
                }
                ImportEffect::CleanupSourceIfMove => {
                    if self.is_hardlink_mode {
                        return Err("CleanupSourceIfMove emitted in hardlink mode".to_owned());
                    }
                    if self.dest != DestState::VerifiedThisJob {
                        return Err(
                            "CleanupSourceIfMove emitted without verified destination copy"
                                .to_owned(),
                        );
                    }
                    if !self.db_committed_this_job {
                        return Err(
                            "CleanupSourceIfMove emitted without DB commit for this job".to_owned()
                        );
                    }
                    self.source_exists = false;
                }
                ImportEffect::PersistJournal => {}
            }
        }
        Ok(())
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
    BeginStaging,
    FinishStaging {
        corrupt_stage: bool,
    },
    RunVerify {
        bit_flip_size: bool,
        bit_flip_crc: bool,
    },
    CompleteCommit,
    CrashBeforeRename,
    CrashAfterRenameBeforeDbCommit,
    CrashAfterDbCommitBeforeSourceCleanup,
    StepFailed,
    RecoverDirect,
}

fn arb_step() -> impl Strategy<Value = ScenarioStep> {
    prop_oneof![
        Just(ScenarioStep::BeginStaging),
        any::<bool>().prop_map(|corrupt_stage| ScenarioStep::FinishStaging { corrupt_stage }),
        (any::<bool>(), any::<bool>()).prop_map(|(bit_flip_size, bit_flip_crc)| {
            ScenarioStep::RunVerify {
                bit_flip_size,
                bit_flip_crc,
            }
        }),
        Just(ScenarioStep::CompleteCommit),
        Just(ScenarioStep::CrashBeforeRename),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn import_state_machine_preserves_physical_copy_and_ownership_invariants(
        (mode, is_hardlink_mode) in arb_mode(),
        source_size in 1u64..1_000_000,
        source_crc in any::<u32>(),
        preexisting_dest in any::<bool>(),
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

        let mut world = PhysicalWorld {
            source_exists: true,
            stage_exists: false,
            stage_matches_source: false,
            dest: if preexisting_dest {
                DestState::OlderOtherFile
            } else {
                DestState::Absent
            },
            db_has_older_record,
            db_committed_this_job: false,
            replace_existing,
            is_hardlink_mode,
            source_size,
            source_crc,
        };

        for step in steps {
            let was_terminal = machine.state.is_terminal();
            let prev_state = machine.state.clone();
            let prev_dest = world.dest;

            match step {
                ScenarioStep::BeginStaging => {
                    let event = ImportEvent::BeginStaging {
                        source_size_bytes: world.source_size,
                        source_crc32: world.source_crc,
                    };
                    if let Ok(effects) = machine.transition(event, now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::FinishStaging { corrupt_stage } => {
                    if matches!(machine.state, ImportState::Staging { .. }) {
                        world.stage_exists = true;
                        world.stage_matches_source = !corrupt_stage;
                    }
                    if let Ok(effects) = machine.transition(ImportEvent::Staged, now) {
                        world.apply_effects(&effects, corrupt_stage).map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::RunVerify {
                    bit_flip_size,
                    bit_flip_crc,
                } => {
                    let corrupted = !world.stage_matches_source || bit_flip_size || bit_flip_crc;
                    let staged_size = if corrupted && bit_flip_size {
                        world.source_size.wrapping_add(1)
                    } else {
                        world.source_size
                    };
                    let staged_crc = if corrupted && (bit_flip_crc || !world.stage_matches_source) {
                        world.source_crc ^ 0xdead_beef
                    } else {
                        world.source_crc
                    };
                    if let Ok(effects) = machine.transition(
                        ImportEvent::Verified {
                            staged_size_bytes: staged_size,
                            staged_crc32: staged_crc,
                        },
                        now,
                    ) {
                        if corrupted {
                            prop_assert!(!effects.contains(&ImportEffect::CommitAtomic));
                            let is_failed = matches!(machine.state, ImportState::Failed { .. });
                            prop_assert!(is_failed);
                        }
                        if effects.contains(&ImportEffect::CommitAtomic)
                            && world.dest == DestState::OlderOtherFile
                            && !world.replace_existing
                        {
                            let fail_effects = machine
                                .transition(
                                    ImportEvent::StepFailed {
                                        reason: "destination already exists".to_owned(),
                                    },
                                    now,
                                )
                                .expect("StepFailed from Committing");
                            world
                                .apply_effects(&fail_effects, false)
                                .map_err(TestCaseError::fail)?;
                        } else {
                            world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                        }
                    }
                }
                ScenarioStep::CompleteCommit => {
                    if let Ok(effects) = machine.transition(ImportEvent::Committed, now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::CrashBeforeRename => {
                    let obs = world.observation();
                    if let Ok(effects) = machine.transition(ImportEvent::Recover(obs), now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                        if matches!(machine.state, ImportState::Committing { .. })
                            && effects.contains(&ImportEffect::ResumeDbCommitAndCleanup)
                        {
                            let fin = machine
                                .transition(ImportEvent::Committed, now)
                                .expect("commit after resume");
                            world.apply_effects(&fin, false).map_err(TestCaseError::fail)?;
                        }
                    }
                }
                ScenarioStep::CrashAfterRenameBeforeDbCommit => {
                    if matches!(machine.state, ImportState::Committing { .. })
                        && world.stage_exists
                        && world.stage_matches_source
                        && (world.dest == DestState::Absent || world.replace_existing)
                    {
                        world.stage_exists = false;
                        world.dest = DestState::VerifiedThisJob;
                    }
                    let obs = world.observation();
                    if let Ok(effects) = machine.transition(ImportEvent::Recover(obs), now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                        if effects.contains(&ImportEffect::ResumeDbCommitAndCleanup) {
                            let fin = machine
                                .transition(ImportEvent::Committed, now)
                                .expect("commit after resume");
                            world.apply_effects(&fin, false).map_err(TestCaseError::fail)?;
                        }
                    }
                }
                ScenarioStep::CrashAfterDbCommitBeforeSourceCleanup => {
                    if matches!(machine.state, ImportState::Committing { .. })
                        && world.stage_exists
                        && world.stage_matches_source
                        && (world.dest == DestState::Absent || world.replace_existing)
                    {
                        world.stage_exists = false;
                        world.dest = DestState::VerifiedThisJob;
                        world.db_committed_this_job = true;
                    }
                    let obs = world.observation();
                    if let Ok(effects) = machine.transition(ImportEvent::Recover(obs), now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::StepFailed => {
                    if let Ok(effects) = machine.transition(
                        ImportEvent::StepFailed {
                            reason: "simulated step failure".to_owned(),
                        },
                        now,
                    ) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                    }
                }
                ScenarioStep::RecoverDirect => {
                    let obs = world.observation();
                    if let Ok(effects) = machine.transition(ImportEvent::Recover(obs), now) {
                        world.apply_effects(&effects, false).map_err(TestCaseError::fail)?;
                        if effects.contains(&ImportEffect::ResumeDbCommitAndCleanup) {
                            let fin = machine
                                .transition(ImportEvent::Committed, now)
                                .expect("commit after resume");
                            world.apply_effects(&fin, false).map_err(TestCaseError::fail)?;
                        }
                    }
                }
            }

            if was_terminal {
                prop_assert_eq!(&machine.state, &prev_state);
            }
            if prev_dest == DestState::OlderOtherFile && !world.replace_existing {
                prop_assert_eq!(world.dest, DestState::OlderOtherFile);
            }
            if world.db_has_older_record && !world.db_committed_this_job {
                prop_assert!(world.source_exists);
            }

            world.check_invariants().map_err(TestCaseError::fail)?;

            let roundtripped = ImportMachine::from_journal(machine.to_journal())
                .expect("journal roundtrip");
            prop_assert_eq!(roundtripped.state.journal_state(), machine.state.journal_state());
            prop_assert_eq!(roundtripped.mode, machine.mode);
        }

        if machine.state.is_terminal() {
            let second_recovery = machine
                .transition(ImportEvent::Recover(world.observation()), now)
                .expect("terminal recovery is idempotent");
            prop_assert!(second_recovery.is_empty());
        }
    }
}
