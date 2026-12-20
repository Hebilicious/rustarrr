use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum SeedingPolicy {
    #[default]
    MoveAndRemoveAtZero,
    HardlinkAndSeed {
        target_ratio_bps: u32,
        max_seed_secs: Option<u64>,
    },
}

impl SeedingPolicy {
    pub fn move_and_remove() -> Self {
        Self::MoveAndRemoveAtZero
    }

    pub fn hardlink_and_seed(target_ratio: f64, max_seed_secs: Option<u64>) -> Self {
        let clamped = if target_ratio.is_finite() && target_ratio > 0.0 {
            (target_ratio * 10_000.0).round().min(f64::from(u32::MAX)) as u32
        } else {
            0
        };
        Self::HardlinkAndSeed {
            target_ratio_bps: clamped,
            max_seed_secs,
        }
    }

    pub fn should_seed_after_complete(self) -> bool {
        match self {
            Self::MoveAndRemoveAtZero => false,
            Self::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => target_ratio_bps > 0 || max_seed_secs.is_some_and(|secs| secs > 0),
        }
    }

    pub fn leaves_files_for_import_move(self) -> bool {
        !self.should_seed_after_complete()
    }

    pub fn requires_hardlink_for_seeding(self) -> bool {
        self.should_seed_after_complete()
    }

    pub fn is_seeding_complete(
        self,
        uploaded_bytes: u64,
        total_bytes: u64,
        seed_elapsed_secs: u64,
    ) -> bool {
        match self {
            Self::MoveAndRemoveAtZero => true,
            Self::HardlinkAndSeed {
                target_ratio_bps,
                max_seed_secs,
            } => {
                let ratio_met = target_ratio_bps == 0
                    || (total_bytes > 0
                        && u128::from(uploaded_bytes) * 10_000
                            >= u128::from(total_bytes) * u128::from(target_ratio_bps));
                let time_met = max_seed_secs.is_some_and(|max| seed_elapsed_secs >= max);
                ratio_met || time_met
            }
        }
    }

    pub fn target_ratio_f64(self) -> f64 {
        match self {
            Self::MoveAndRemoveAtZero => 0.0,
            Self::HardlinkAndSeed {
                target_ratio_bps, ..
            } => f64::from(target_ratio_bps) / 10_000.0,
        }
    }

    pub fn max_seed_secs(self) -> Option<u64> {
        match self {
            Self::MoveAndRemoveAtZero => Some(0),
            Self::HardlinkAndSeed { max_seed_secs, .. } => max_seed_secs,
        }
    }
}
