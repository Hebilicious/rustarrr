use chrono::{DateTime, Duration, TimeZone, Utc};
use proptest::prelude::*;
use rustarrr_domain::HealthSeverity;
use rustarrr_indexers::{
    AttemptGate, BackoffEvent, BackoffMachine, BackoffPolicy, BackoffState, FailureKind,
    GateDecision,
};

#[derive(Debug, Clone)]
enum Step {
    Success {
        delta_secs: i64,
    },
    Failure {
        delta_secs: i64,
        cause: String,
        kind: FailureKind,
        retry_after_secs: Option<u64>,
    },
    CheckGate {
        delta_secs: i64,
    },
}

fn failure_kind_strategy() -> impl Strategy<Value = FailureKind> {
    prop_oneof![
        Just(FailureKind::Timeout),
        Just(FailureKind::Network),
        Just(FailureKind::HttpStatus(502)),
        Just(FailureKind::RateLimited),
        Just(FailureKind::CloudflareChallenge),
        Just(FailureKind::SolverUnavailable),
        Just(FailureKind::Unauthorized),
        Just(FailureKind::ParseError),
        Just(FailureKind::Other),
    ]
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        (0i64..=10_000).prop_map(|delta_secs| Step::Success { delta_secs }),
        (
            0i64..=10_000,
            "[a-z0-9 _:-]{1,24}",
            failure_kind_strategy(),
            prop::option::of(prop_oneof![0u64..=7_200, Just(u64::MAX)]),
        )
            .prop_map(|(delta_secs, cause, kind, retry_after_secs)| {
                Step::Failure {
                    delta_secs,
                    cause,
                    kind,
                    retry_after_secs,
                }
            }),
        (0i64..=10_000).prop_map(|delta_secs| Step::CheckGate { delta_secs }),
    ]
}

fn independent_expected_delay(
    base_delay: u64,
    max_delay: u64,
    failures: u32,
    retry_after_secs: Option<u64>,
) -> u64 {
    let mut doubled = base_delay;
    for _ in 1..failures {
        doubled = doubled.saturating_mul(2).min(max_delay);
    }
    let bounded = doubled.min(max_delay);
    match retry_after_secs {
        Some(hint) => bounded.max(hint).min(max_delay),
        None => bounded,
    }
}

struct ReferenceModel {
    failures: u32,
    next_retry_at: Option<DateTime<Utc>>,
    last_cause: Option<String>,
}

impl ReferenceModel {
    fn new() -> Self {
        Self {
            failures: 0,
            next_retry_at: None,
            last_cause: None,
        }
    }
}

proptest! {
    #[test]
    fn backoff_machine_matches_independent_reference_model(
        base_delay in 1u64..=120,
        max_mult in 1u64..=64,
        trip_threshold in 1u32..=6,
        steps in prop::collection::vec(step_strategy(), 1..80),
    ) {
        let max_delay = base_delay * max_mult;
        let policy = BackoffPolicy {
            base_delay_secs: base_delay,
            max_delay_secs: max_delay,
            trip_threshold,
        };
        let mut machine = BackoffMachine::new(policy);
        let mut model = ReferenceModel::new();
        let mut now = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();

        for step in steps {
            match step {
                Step::Success { delta_secs } => {
                    now += Duration::seconds(delta_secs);
                    machine.apply(BackoffEvent::Success { attempt_id: None }, now);
                    model.failures = 0;
                    model.next_retry_at = None;
                    model.last_cause = None;

                    prop_assert_eq!(machine.state(), &BackoffState::Healthy);
                    prop_assert_eq!(machine.gate(now), GateDecision::Allowed);
                    prop_assert!(machine.health_issue("indexer:test").is_none());
                }
                Step::Failure { delta_secs, cause, kind, retry_after_secs } => {
                    now += Duration::seconds(delta_secs);
                    machine.apply(
                        BackoffEvent::Failure {
                            attempt_id: None,
                            cause: cause.clone(),
                            kind,
                            retry_after_secs,
                        },
                        now,
                    );

                    model.failures = model.failures.saturating_add(1);
                    let expected_delay = independent_expected_delay(
                        base_delay,
                        max_delay,
                        model.failures,
                        retry_after_secs,
                    );
                    let expected_retry = now + Duration::seconds(expected_delay as i64);
                    model.next_retry_at = Some(expected_retry);
                    model.last_cause = Some(cause.clone());

                    let issue = machine.health_issue("indexer:test").expect("health issue on failure");
                    prop_assert_eq!(issue.cause, cause);
                    prop_assert_eq!(issue.retry_after, Some(expected_retry));

                    if model.failures >= trip_threshold {
                        let is_tripped = matches!(machine.state(), BackoffState::Tripped { .. });
                        prop_assert!(is_tripped, "expected Tripped state");
                        prop_assert_eq!(issue.severity, HealthSeverity::Error);
                    } else {
                        let is_degraded = matches!(machine.state(), BackoffState::Degraded { .. });
                        prop_assert!(is_degraded, "expected Degraded state");
                        prop_assert_eq!(issue.severity, HealthSeverity::Warning);
                    }

                    let before = expected_retry - Duration::seconds(1);
                    let is_blocked = matches!(machine.gate(before), GateDecision::Blocked { .. });
                    prop_assert!(is_blocked, "expected Blocked before retry_after");
                    prop_assert_eq!(machine.gate(expected_retry), GateDecision::ProbeAllowed);
                }
                Step::CheckGate { delta_secs } => {
                    now += Duration::seconds(delta_secs);
                    match (model.next_retry_at, machine.gate(now)) {
                        (None, GateDecision::Allowed) => {}
                        (Some(until), GateDecision::Blocked { retry_after, cause }) => {
                            prop_assert!(now < until);
                            prop_assert_eq!(retry_after, until);
                            prop_assert_eq!(Some(cause), model.last_cause.clone());
                        }
                        (Some(until), GateDecision::ProbeAllowed) => {
                            prop_assert!(now >= until);
                        }
                        (expected, actual) => {
                            prop_assert!(false, "gate mismatch: expected {:?}, got {:?}", expected, actual);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn consecutive_failures_double_exponentially_up_to_cap(
        base_delay in 1u64..=300,
        max_delay in 300u64..=86_400,
    ) {
        let policy = BackoffPolicy {
            base_delay_secs: base_delay,
            max_delay_secs: max_delay,
            trip_threshold: 3,
        };
        let mut machine = BackoffMachine::new(policy);
        let now = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();

        let mut expected = base_delay.min(max_delay);
        for _ in 1..=12 {
            machine.apply(
                BackoffEvent::Failure {
                    attempt_id: None,
                    cause: "err".to_owned(),
                    kind: FailureKind::Network,
                    retry_after_secs: None,
                },
                now,
            );
            let actual_retry = machine.health_issue("indexer:exp").unwrap().retry_after.unwrap();
            prop_assert_eq!(actual_retry, now + Duration::seconds(expected as i64));
            expected = expected.saturating_mul(2).min(max_delay);
        }
    }
}

#[test]
fn probe_reservation_prevents_stampede_and_stale_success_cannot_clear_newer_failure() {
    let policy = BackoffPolicy {
        base_delay_secs: 30,
        max_delay_secs: 300,
        trip_threshold: 2,
    };
    let mut machine = BackoffMachine::new(policy);
    let t0 = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();

    let AttemptGate::Allowed { attempt_id: a1 } = machine.begin_attempt(t0) else {
        panic!("a1 must be allowed");
    };
    let AttemptGate::Allowed { attempt_id: a2 } = machine.begin_attempt(t0) else {
        panic!("a2 must be allowed");
    };
    assert!(a2 > a1);

    machine.apply(
        BackoffEvent::Failure {
            attempt_id: Some(a2),
            cause: "HTTP 503".to_owned(),
            kind: FailureKind::HttpStatus(503),
            retry_after_secs: None,
        },
        t0,
    );
    assert!(matches!(
        machine.state(),
        BackoffState::Degraded {
            consecutive_failures: 1,
            ..
        }
    ));

    machine.apply(
        BackoffEvent::Success {
            attempt_id: Some(a1),
        },
        t0,
    );
    assert!(matches!(
        machine.state(),
        BackoffState::Degraded {
            consecutive_failures: 1,
            ..
        }
    ));

    let t_probe = t0 + Duration::seconds(30);
    let AttemptGate::ProbeReserved { attempt_id: p1 } = machine.begin_attempt(t_probe) else {
        panic!("first caller at retry_after must reserve probe");
    };
    assert!(matches!(
        machine.begin_attempt(t_probe),
        AttemptGate::ProbeInFlight { .. }
    ));
    assert!(machine.health_issue("indexer:test").is_some());

    machine.apply(BackoffEvent::ProbeCancelled { attempt_id: p1 }, t_probe);
    assert!(matches!(
        machine.state(),
        BackoffState::Degraded {
            consecutive_failures: 1,
            ..
        }
    ));

    let AttemptGate::ProbeReserved { attempt_id: p2 } = machine.begin_attempt(t_probe) else {
        panic!("probe should be re-reservable after cancellation");
    };
    machine.apply(
        BackoffEvent::Success {
            attempt_id: Some(p2),
        },
        t_probe,
    );
    assert_eq!(machine.state(), &BackoffState::Healthy);
    assert!(machine.health_issue("indexer:test").is_none());
}
