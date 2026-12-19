use chrono::{DateTime, Duration, Utc};
use rustarrr_domain::{ExtensionError, HealthIssue, HealthSeverity};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Timeout,
    Network,
    HttpStatus(u16),
    RateLimited,
    CloudflareChallenge,
    SolverUnavailable,
    Unauthorized,
    ParseError,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BackoffState {
    Healthy,
    Degraded {
        consecutive_failures: u32,
        next_retry_at: DateTime<Utc>,
        last_cause: String,
        last_kind: FailureKind,
    },
    Tripped {
        consecutive_failures: u32,
        next_retry_at: DateTime<Utc>,
        last_cause: String,
        last_kind: FailureKind,
    },
    Probing {
        attempt_id: u64,
        previous_failures: u32,
        next_retry_at: DateTime<Utc>,
        last_cause: String,
        last_kind: FailureKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackoffEvent {
    Success {
        attempt_id: Option<u64>,
    },
    Failure {
        attempt_id: Option<u64>,
        cause: String,
        kind: FailureKind,
        retry_after_secs: Option<u64>,
    },
    ProbeCancelled {
        attempt_id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Allowed,
    ProbeAllowed,
    ProbeInFlight {
        retry_after: DateTime<Utc>,
        cause: String,
    },
    Blocked {
        retry_after: DateTime<Utc>,
        cause: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptGate {
    Allowed {
        attempt_id: u64,
    },
    ProbeReserved {
        attempt_id: u64,
    },
    ProbeInFlight {
        retry_after: DateTime<Utc>,
        cause: String,
    },
    Blocked {
        retry_after: DateTime<Utc>,
        cause: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffPolicy {
    pub base_delay_secs: u64,
    pub max_delay_secs: u64,
    pub trip_threshold: u32,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        Self {
            base_delay_secs: 30,
            max_delay_secs: 3600,
            trip_threshold: 3,
        }
    }
}

impl BackoffPolicy {
    pub fn normalized(self) -> Self {
        let base_delay_secs = self.base_delay_secs.max(1);
        let max_delay_secs = self.max_delay_secs.max(base_delay_secs);
        let trip_threshold = self.trip_threshold.max(1);
        Self {
            base_delay_secs,
            max_delay_secs,
            trip_threshold,
        }
    }

    pub fn compute_delay_secs(
        self,
        consecutive_failures: u32,
        retry_after_secs: Option<u64>,
    ) -> u64 {
        let policy = self.normalized();
        let shift = consecutive_failures.saturating_sub(1).min(30);
        let factor = 1u64 << shift;
        let exp = policy
            .base_delay_secs
            .saturating_mul(factor)
            .min(policy.max_delay_secs);
        match retry_after_secs {
            Some(hint) => exp.max(hint).min(policy.max_delay_secs),
            None => exp,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackoffMachine {
    policy: BackoffPolicy,
    state: BackoffState,
    next_attempt_id: u64,
    latest_failure_epoch: u64,
}

impl BackoffMachine {
    pub fn new(policy: BackoffPolicy) -> Self {
        Self {
            policy: policy.normalized(),
            state: BackoffState::Healthy,
            next_attempt_id: 1,
            latest_failure_epoch: 0,
        }
    }

    pub fn state(&self) -> &BackoffState {
        &self.state
    }

    pub fn policy(&self) -> BackoffPolicy {
        self.policy
    }

    pub fn gate(&self, now: DateTime<Utc>) -> GateDecision {
        match &self.state {
            BackoffState::Healthy => GateDecision::Allowed,
            BackoffState::Probing {
                next_retry_at,
                last_cause,
                ..
            } => GateDecision::ProbeInFlight {
                retry_after: *next_retry_at,
                cause: last_cause.clone(),
            },
            BackoffState::Degraded {
                next_retry_at,
                last_cause,
                ..
            }
            | BackoffState::Tripped {
                next_retry_at,
                last_cause,
                ..
            } => {
                if now >= *next_retry_at {
                    GateDecision::ProbeAllowed
                } else {
                    GateDecision::Blocked {
                        retry_after: *next_retry_at,
                        cause: last_cause.clone(),
                    }
                }
            }
        }
    }

    pub fn begin_attempt(&mut self, now: DateTime<Utc>) -> AttemptGate {
        match self.state.clone() {
            BackoffState::Healthy => {
                let attempt_id = self.allocate_attempt_id();
                AttemptGate::Allowed { attempt_id }
            }
            BackoffState::Probing {
                next_retry_at,
                last_cause,
                ..
            } => AttemptGate::ProbeInFlight {
                retry_after: next_retry_at,
                cause: last_cause,
            },
            BackoffState::Degraded {
                consecutive_failures,
                next_retry_at,
                last_cause,
                last_kind,
            }
            | BackoffState::Tripped {
                consecutive_failures,
                next_retry_at,
                last_cause,
                last_kind,
            } => {
                if now < next_retry_at {
                    return AttemptGate::Blocked {
                        retry_after: next_retry_at,
                        cause: last_cause,
                    };
                }
                let attempt_id = self.allocate_attempt_id();
                self.state = BackoffState::Probing {
                    attempt_id,
                    previous_failures: consecutive_failures,
                    next_retry_at,
                    last_cause,
                    last_kind,
                };
                AttemptGate::ProbeReserved { attempt_id }
            }
        }
    }

    pub fn apply(&mut self, event: BackoffEvent, now: DateTime<Utc>) -> &BackoffState {
        match event {
            BackoffEvent::Success { attempt_id } => {
                if let Some(id) = attempt_id {
                    if id < self.latest_failure_epoch {
                        return &self.state;
                    }
                    if let BackoffState::Probing {
                        attempt_id: probe_id,
                        ..
                    } = self.state
                        && id < probe_id
                    {
                        return &self.state;
                    }
                }
                self.state = BackoffState::Healthy;
            }
            BackoffEvent::ProbeCancelled { attempt_id } => {
                if let BackoffState::Probing {
                    attempt_id: probe_id,
                    previous_failures,
                    next_retry_at,
                    last_cause,
                    last_kind,
                } = &self.state
                    && *probe_id == attempt_id
                {
                    let prev = *previous_failures;
                    let retry = *next_retry_at;
                    let cause = last_cause.clone();
                    let kind = *last_kind;
                    self.state = self.failed_state(prev, retry, cause, kind);
                }
            }
            BackoffEvent::Failure {
                attempt_id,
                cause,
                kind,
                retry_after_secs,
            } => {
                if let Some(id) = attempt_id {
                    if id < self.latest_failure_epoch {
                        return &self.state;
                    }
                    self.latest_failure_epoch = id;
                }
                let prev_failures = match &self.state {
                    BackoffState::Healthy => 0,
                    BackoffState::Degraded {
                        consecutive_failures,
                        ..
                    }
                    | BackoffState::Tripped {
                        consecutive_failures,
                        ..
                    } => *consecutive_failures,
                    BackoffState::Probing {
                        previous_failures, ..
                    } => *previous_failures,
                };
                let consecutive_failures = prev_failures.saturating_add(1);
                let delay_secs = self
                    .policy
                    .compute_delay_secs(consecutive_failures, retry_after_secs);
                let delay_i64 = i64::try_from(delay_secs).unwrap_or(i64::MAX / 2);
                let next_retry_at = now
                    .checked_add_signed(Duration::seconds(delay_i64))
                    .unwrap_or(now);

                self.state = self.failed_state(consecutive_failures, next_retry_at, cause, kind);
            }
        }
        &self.state
    }

    pub fn health_issue(&self, component: &str) -> Option<HealthIssue> {
        match &self.state {
            BackoffState::Healthy => None,
            BackoffState::Degraded {
                next_retry_at,
                last_cause,
                ..
            } => Some(HealthIssue {
                component: component.to_owned(),
                severity: HealthSeverity::Warning,
                cause: last_cause.clone(),
                retry_after: Some(*next_retry_at),
            }),
            BackoffState::Tripped {
                next_retry_at,
                last_cause,
                ..
            } => Some(HealthIssue {
                component: component.to_owned(),
                severity: HealthSeverity::Error,
                cause: last_cause.clone(),
                retry_after: Some(*next_retry_at),
            }),
            BackoffState::Probing {
                previous_failures,
                next_retry_at,
                last_cause,
                ..
            } => Some(HealthIssue {
                component: component.to_owned(),
                severity: if *previous_failures >= self.policy.trip_threshold {
                    HealthSeverity::Error
                } else {
                    HealthSeverity::Warning
                },
                cause: last_cause.clone(),
                retry_after: Some(*next_retry_at),
            }),
        }
    }

    fn allocate_attempt_id(&mut self) -> u64 {
        let id = self.next_attempt_id;
        self.next_attempt_id = self.next_attempt_id.saturating_add(1);
        id
    }

    fn failed_state(
        &self,
        consecutive_failures: u32,
        next_retry_at: DateTime<Utc>,
        last_cause: String,
        last_kind: FailureKind,
    ) -> BackoffState {
        if consecutive_failures >= self.policy.trip_threshold {
            BackoffState::Tripped {
                consecutive_failures,
                next_retry_at,
                last_cause,
                last_kind,
            }
        } else {
            BackoffState::Degraded {
                consecutive_failures,
                next_retry_at,
                last_cause,
                last_kind,
            }
        }
    }
}

pub fn classify_error(err: &ExtensionError) -> (FailureKind, String, Option<u64>) {
    match err {
        ExtensionError::RateLimited {
            message,
            retry_after_secs,
        } => (FailureKind::RateLimited, message.clone(), *retry_after_secs),
        ExtensionError::Unauthorized { message } => {
            (FailureKind::Unauthorized, message.clone(), None)
        }
        ExtensionError::Unavailable { message } => {
            let lower = message.to_ascii_lowercase();
            let kind = if lower.contains("timeout") || lower.contains("timed out") {
                FailureKind::Timeout
            } else if lower.contains("solver") {
                FailureKind::SolverUnavailable
            } else if lower.contains("cloudflare") {
                FailureKind::CloudflareChallenge
            } else if let Some(code) = extract_http_status(&lower) {
                FailureKind::HttpStatus(code)
            } else {
                FailureKind::Network
            };
            (kind, message.clone(), None)
        }
        ExtensionError::InvalidInput { message } => {
            (FailureKind::ParseError, message.clone(), None)
        }
        ExtensionError::NotFound { message } => {
            (FailureKind::HttpStatus(404), message.clone(), None)
        }
        ExtensionError::DmcaInfringing { message } | ExtensionError::Internal { message } => {
            (FailureKind::Other, message.clone(), None)
        }
    }
}

fn extract_http_status(lower: &str) -> Option<u16> {
    let idx = lower.find("http ")?;
    let rest = &lower[idx + 5..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() == 3 {
        digits.parse::<u16>().ok()
    } else {
        None
    }
}
