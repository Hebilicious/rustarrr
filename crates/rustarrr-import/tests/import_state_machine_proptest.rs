use chrono::Utc;
use proptest::prelude::*;
use rustarrr_import::{
    ImportEffect, ImportEvent, ImportMachine, ImportMode, ImportState, RecoveryObservation,
};
use rustarrr_store::MediaTarget;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OraclePhase {
    Planned,
    Staging { size: u64, crc: u32 },
    Verifying { size: u64, crc: u32 },
    Committing { size: u64, crc: u32 },
    Committed { size: u64, crc: u32 },
    Failed,
    RolledBack,
}

#[derive(Debug, Clone)]
struct OracleModel {
    phase: OraclePhase,
    mode: ImportMode,
}

impl OracleModel {
    fn new(mode: ImportMode) -> Self {
        Self {
            phase: OraclePhase::Planned,
            mode,
        }
    }

    fn apply(&mut self, event: &ImportEvent) -> Result<Vec<ImportEffect>, ()> {
        match (self.phase, event) {
            (
                OraclePhase::Planned,
                ImportEvent::BeginStaging {
                    source_size_bytes,
                    source_crc32,
                },
            ) => {
                self.phase = OraclePhase::Staging {
                    size: *source_size_bytes,
                    crc: *source_crc32,
                };
                Ok(vec![ImportEffect::PersistJournal, ImportEffect::StageFile])
            }
            (OraclePhase::Staging { size, crc }, ImportEvent::Staged) => {
                self.phase = OraclePhase::Verifying { size, crc };
                Ok(vec![
                    ImportEffect::PersistJournal,
                    ImportEffect::VerifyStagedFile,
                ])
            }
            (
                OraclePhase::Verifying { size, crc },
                ImportEvent::Verified {
                    staged_size_bytes,
                    staged_crc32,
                },
            ) => {
                if *staged_size_bytes == size && *staged_crc32 == crc {
                    self.phase = OraclePhase::Committing { size, crc };
                    Ok(vec![
                        ImportEffect::PersistJournal,
                        ImportEffect::CommitAtomic,
                    ])
                } else {
                    self.phase = OraclePhase::Failed;
                    Ok(vec![
                        ImportEffect::CleanupStageFile,
                        ImportEffect::PersistJournal,
                    ])
                }
            }
            (OraclePhase::Committing { size, crc }, ImportEvent::Committed) => {
                self.phase = OraclePhase::Committed { size, crc };
                Ok(vec![ImportEffect::PersistJournal])
            }
            (OraclePhase::Planned, ImportEvent::StepFailed { .. }) => {
                self.phase = OraclePhase::Failed;
                Ok(vec![ImportEffect::PersistJournal])
            }
            (
                OraclePhase::Staging { .. }
                | OraclePhase::Verifying { .. }
                | OraclePhase::Committing { .. },
                ImportEvent::StepFailed { .. },
            ) => {
                self.phase = OraclePhase::Failed;
                Ok(vec![
                    ImportEffect::CleanupStageFile,
                    ImportEffect::PersistJournal,
                ])
            }
            (
                OraclePhase::Planned | OraclePhase::Staging { .. } | OraclePhase::Verifying { .. },
                ImportEvent::Recover(obs),
            ) => {
                self.phase = OraclePhase::RolledBack;
                let mut effects = Vec::new();
                if obs.stage_exists {
                    effects.push(ImportEffect::CleanupStageFile);
                }
                effects.push(ImportEffect::PersistJournal);
                Ok(effects)
            }
            (OraclePhase::Committing { size, crc }, ImportEvent::Recover(obs)) => {
                let mut effects = Vec::new();
                if obs.stage_exists {
                    effects.push(ImportEffect::CleanupStageFile);
                }
                if obs.db_committed {
                    self.phase = OraclePhase::Committed { size, crc };
                    if self.mode.removes_source() {
                        effects.push(ImportEffect::CleanupSourceIfMove);
                    }
                    effects.push(ImportEffect::PersistJournal);
                } else if obs.dest_exists && obs.dest_crc_matches {
                    effects.push(ImportEffect::ResumeDbCommitAndCleanup);
                } else if obs.dest_exists && !obs.dest_crc_matches {
                    self.phase = OraclePhase::Failed;
                    effects.push(ImportEffect::PersistJournal);
                } else {
                    self.phase = OraclePhase::RolledBack;
                    effects.push(ImportEffect::PersistJournal);
                }
                Ok(effects)
            }
            (
                OraclePhase::Committed { .. } | OraclePhase::Failed | OraclePhase::RolledBack,
                ImportEvent::Recover(_),
            ) => Ok(Vec::new()),
            _ => Err(()),
        }
    }

    fn matches(&self, state: &ImportState) -> bool {
        match (self.phase, state) {
            (OraclePhase::Planned, ImportState::Planned) => true,
            (
                OraclePhase::Staging { size, crc },
                ImportState::Staging {
                    source_size_bytes,
                    source_crc32,
                },
            ) => size == *source_size_bytes && crc == *source_crc32,
            (
                OraclePhase::Verifying { size, crc },
                ImportState::Verifying {
                    source_size_bytes,
                    source_crc32,
                },
            ) => size == *source_size_bytes && crc == *source_crc32,
            (
                OraclePhase::Committing { size, crc },
                ImportState::Committing {
                    source_size_bytes,
                    source_crc32,
                    staged_crc32,
                },
            ) => size == *source_size_bytes && crc == *source_crc32 && crc == *staged_crc32,
            (
                OraclePhase::Committed { size, crc },
                ImportState::Committed { size_bytes, crc32 },
            ) => size == *size_bytes && crc == *crc32,
            (OraclePhase::Failed, ImportState::Failed { .. }) => true,
            (OraclePhase::RolledBack, ImportState::RolledBack { .. }) => true,
            _ => false,
        }
    }
}

fn arb_mode() -> impl Strategy<Value = ImportMode> {
    prop_oneof![
        Just(ImportMode::MoveAndRemove),
        Just(ImportMode::Hardlink {
            allow_copy_fallback: false,
        }),
        Just(ImportMode::Hardlink {
            allow_copy_fallback: true,
        }),
    ]
}

fn arb_event() -> impl Strategy<Value = ImportEvent> {
    prop_oneof![
        (1u64..100_000, any::<u32>()).prop_map(|(source_size_bytes, source_crc32)| {
            ImportEvent::BeginStaging {
                source_size_bytes,
                source_crc32,
            }
        }),
        Just(ImportEvent::Staged),
        (1u64..100_000, any::<u32>()).prop_map(|(staged_size_bytes, staged_crc32)| {
            ImportEvent::Verified {
                staged_size_bytes,
                staged_crc32,
            }
        }),
        Just(ImportEvent::Committed),
        Just(ImportEvent::StepFailed {
            reason: "io error".to_owned(),
        }),
        (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(stage_exists, dest_exists, dest_crc_matches, db_committed)| {
                ImportEvent::Recover(RecoveryObservation {
                    stage_exists,
                    dest_exists,
                    dest_crc_matches,
                    db_committed,
                })
            }
        ),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn import_state_machine_matches_oracle_over_arbitrary_event_sequences(
        mode in arb_mode(),
        events in prop::collection::vec(arb_event(), 1..40),
        match_crc_when_verifying in any::<bool>(),
    ) {
        let now = Utc::now();
        let mut machine = ImportMachine::planned(
            "job-prop".to_owned(),
            MediaTarget::Title { id: "t-1".to_owned() },
            Some("dl-1".to_owned()),
            "mf-1".to_owned(),
            "/downloads/movie.mkv".to_owned(),
            "/library/Movie/.rustarrr-stage.job-prop.part".to_owned(),
            "/library/Movie/Movie.mkv".to_owned(),
            mode,
            vec!["eng".to_owned()],
            now,
        );
        let mut oracle = OracleModel::new(mode);

        for raw_event in events {
            let event = match (&machine.state, raw_event) {
                (
                    ImportState::Verifying {
                        source_size_bytes,
                        source_crc32,
                    },
                    ImportEvent::Verified { .. },
                ) if match_crc_when_verifying => ImportEvent::Verified {
                    staged_size_bytes: *source_size_bytes,
                    staged_crc32: *source_crc32,
                },
                (_, other) => other,
            };

            let prev_terminal = machine.state.is_terminal();
            let prev_state = machine.state.clone();

            let expected = oracle.apply(&event);
            let actual = machine.transition(event.clone(), now);

            match (expected, actual) {
                (Ok(exp_effects), Ok(act_effects)) => {
                    prop_assert_eq!(act_effects, exp_effects);
                    prop_assert!(oracle.matches(&machine.state));
                }
                (Err(()), Err(_)) => {
                    prop_assert_eq!(&machine.state, &prev_state);
                }
                (exp, act) => {
                    prop_assert!(false, "divergence on {:?}: expected {:?}, got {:?}", event, exp, act);
                }
            }

            if prev_terminal {
                prop_assert_eq!(&machine.state, &prev_state);
            }

            let roundtripped = ImportMachine::from_journal(machine.to_journal())
                .expect("journal roundtrip");
            prop_assert_eq!(roundtripped.state.journal_state(), machine.state.journal_state());
            prop_assert_eq!(roundtripped.mode, machine.mode);
        }
    }
}
