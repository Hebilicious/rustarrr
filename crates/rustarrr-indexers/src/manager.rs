use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use rustarrr_domain::{ExtensionError, HealthIssue, Indexer, IndexerQuery, IndexerRelease};
use tokio::sync::{mpsc, watch};

use crate::backoff::{
    AttemptGate, BackoffEvent, BackoffMachine, BackoffPolicy, BackoffState, FailureKind,
    classify_error,
};

pub const DEFAULT_FEED_SYNC_INTERVAL_SECS: i64 = 15 * 60;

pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    pub fn new(initial: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(initial),
        }
    }

    pub fn advance(&self, delta: ChronoDuration) {
        if let Ok(mut guard) = self.now.lock() {
            *guard += delta;
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        self.now.lock().map(|g| *g).unwrap_or_else(|_| Utc::now())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexerOutcome {
    Succeeded {
        indexer_id: String,
        releases: Vec<IndexerRelease>,
    },
    Failed {
        indexer_id: String,
        cause: String,
        retry_after: Option<DateTime<Utc>>,
    },
    BackedOff {
        indexer_id: String,
        cause: String,
        retry_after: DateTime<Utc>,
    },
}

#[derive(Debug, Clone)]
pub struct FanoutReport {
    pub releases: Vec<IndexerRelease>,
    pub outcomes: Vec<IndexerOutcome>,
}

#[derive(Debug, Clone)]
pub struct FeedSyncReport {
    pub releases: Vec<IndexerRelease>,
    pub outcomes: Vec<IndexerOutcome>,
    pub synced_at: DateTime<Utc>,
    pub from_cache: bool,
}

#[derive(Clone)]
enum FeedSyncState {
    Idle,
    InFlight {
        rx: watch::Receiver<Option<FeedSyncReport>>,
    },
    Fresh {
        synced_at: DateTime<Utc>,
        releases: Vec<IndexerRelease>,
    },
}

struct InFlightFeedGuard<'a> {
    state: &'a Mutex<FeedSyncState>,
    completed: bool,
}

impl Drop for InFlightFeedGuard<'_> {
    fn drop(&mut self) {
        if !self.completed
            && let Ok(mut guard) = self.state.lock()
            && matches!(*guard, FeedSyncState::InFlight { .. })
        {
            *guard = FeedSyncState::Idle;
        }
    }
}

struct ProbeGuard {
    backoff: Arc<Mutex<BackoffMachine>>,
    attempt_id: u64,
    is_probe: bool,
    settled: bool,
}

impl ProbeGuard {
    fn disarm(&mut self) {
        self.settled = true;
    }
}

impl Drop for ProbeGuard {
    fn drop(&mut self) {
        if self.is_probe
            && !self.settled
            && let Ok(mut guard) = self.backoff.lock()
        {
            guard.apply(
                BackoffEvent::ProbeCancelled {
                    attempt_id: self.attempt_id,
                },
                Utc::now(),
            );
        }
    }
}

struct ManagedIndexer {
    indexer: Arc<dyn Indexer>,
    backoff: Arc<Mutex<BackoffMachine>>,
    timeout: Duration,
}

pub struct IndexerManager {
    indexers: Vec<ManagedIndexer>,
    policy: BackoffPolicy,
    default_timeout: Duration,
    feed_sync_interval: ChronoDuration,
    clock: Arc<dyn Clock>,
    feed_state: Mutex<FeedSyncState>,
}

impl IndexerManager {
    pub fn new(policy: BackoffPolicy, default_timeout: Duration) -> Self {
        Self::with_clock(
            policy,
            default_timeout,
            ChronoDuration::seconds(DEFAULT_FEED_SYNC_INTERVAL_SECS),
            Arc::new(SystemClock),
        )
    }

    pub fn with_clock(
        policy: BackoffPolicy,
        default_timeout: Duration,
        feed_sync_interval: ChronoDuration,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            indexers: Vec::new(),
            policy: policy.normalized(),
            default_timeout,
            feed_sync_interval,
            clock,
            feed_state: Mutex::new(FeedSyncState::Idle),
        }
    }

    pub fn register(&mut self, indexer: Arc<dyn Indexer>) {
        self.register_with_timeout(indexer, self.default_timeout);
    }

    pub fn register_with_timeout(&mut self, indexer: Arc<dyn Indexer>, timeout: Duration) {
        self.indexers.push(ManagedIndexer {
            indexer,
            backoff: Arc::new(Mutex::new(BackoffMachine::new(self.policy))),
            timeout,
        });
    }

    pub fn upsert(&mut self, indexer: Arc<dyn Indexer>) {
        let id = indexer.id();
        if let Some(existing) = self.indexers.iter_mut().find(|m| m.indexer.id() == id) {
            existing.indexer = indexer;
        } else {
            self.register(indexer);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.indexers.is_empty()
    }

    pub fn contains(&self, indexer_id: &str) -> bool {
        self.indexers.iter().any(|m| m.indexer.id() == indexer_id)
    }

    pub fn get(&self, indexer_id: &str) -> Option<Arc<dyn Indexer>> {
        self.indexers
            .iter()
            .find(|m| m.indexer.id() == indexer_id)
            .map(|m| Arc::clone(&m.indexer))
    }

    pub fn seed_backoff(
        &self,
        indexer_id: &str,
        until: Option<DateTime<Utc>>,
        cause: Option<String>,
    ) {
        let Some(entry) = self.indexers.iter().find(|m| m.indexer.id() == indexer_id) else {
            return;
        };
        let now = self.clock.now();
        let Ok(mut guard) = entry.backoff.lock() else {
            return;
        };
        match until {
            Some(dt) if dt > now => {
                let remaining = (dt - now).num_seconds().max(1) as u64;
                guard.apply(
                    BackoffEvent::Failure {
                        attempt_id: None,
                        cause: cause.unwrap_or_else(|| "Indexer backed off".to_owned()),
                        kind: FailureKind::Other,
                        retry_after_secs: Some(remaining),
                    },
                    now,
                );
            }
            _ => {
                guard.apply(BackoffEvent::Success { attempt_id: None }, now);
            }
        }
    }

    pub fn record_test_success(&self, indexer_id: &str) {
        if let Some(entry) = self.indexers.iter().find(|m| m.indexer.id() == indexer_id)
            && let Ok(mut guard) = entry.backoff.lock()
        {
            guard.apply(BackoffEvent::Success { attempt_id: None }, self.clock.now());
        }
    }

    pub fn record_test_failure(
        &self,
        indexer_id: &str,
        err: &ExtensionError,
    ) -> Option<DateTime<Utc>> {
        let entry = self
            .indexers
            .iter()
            .find(|m| m.indexer.id() == indexer_id)?;
        let (kind, cause, retry_after_secs) = classify_error(err);
        record_failure(
            &entry.backoff,
            None,
            cause,
            kind,
            retry_after_secs,
            self.clock.now(),
        )
    }

    pub fn backoff_state(&self, indexer_id: &str) -> Option<BackoffState> {
        let entry = self
            .indexers
            .iter()
            .find(|m| m.indexer.id() == indexer_id)?;
        entry.backoff.lock().ok().map(|b| b.state().clone())
    }

    pub fn health_issues(&self) -> Vec<HealthIssue> {
        let mut issues = Vec::new();
        for entry in &self.indexers {
            if let Ok(guard) = entry.backoff.lock()
                && let Some(issue) = guard.health_issue(&format!("indexer:{}", entry.indexer.id()))
            {
                issues.push(issue);
            }
        }
        issues
    }

    pub async fn search(&self, query: &IndexerQuery) -> FanoutReport {
        self.search_filtered(query, None).await
    }

    pub async fn search_filtered(
        &self,
        query: &IndexerQuery,
        filter_ids: Option<&[String]>,
    ) -> FanoutReport {
        let now = self.clock.now();
        let futures = self
            .indexers
            .iter()
            .filter(|entry| {
                filter_ids.is_none_or(|ids| ids.iter().any(|id| id == entry.indexer.id()))
            })
            .map(|entry| {
                let indexer = Arc::clone(&entry.indexer);
                let backoff = Arc::clone(&entry.backoff);
                let timeout = entry.timeout;
                let clock = Arc::clone(&self.clock);
                async move { run_one_search(indexer, backoff, timeout, clock, now, query).await }
            });

        let outcomes = join_all(futures).await;
        let releases = collect_and_dedup(&outcomes);
        FanoutReport { releases, outcomes }
    }

    pub fn search_stream(&self, query: IndexerQuery) -> mpsc::Receiver<IndexerOutcome> {
        let capacity = self.indexers.len().max(1);
        let (tx, rx) = mpsc::channel(capacity);
        let now = self.clock.now();
        let query = Arc::new(query);

        for entry in &self.indexers {
            let indexer = Arc::clone(&entry.indexer);
            let backoff = Arc::clone(&entry.backoff);
            let timeout = entry.timeout;
            let clock = Arc::clone(&self.clock);
            let query = Arc::clone(&query);
            let tx = tx.clone();

            tokio::spawn(async move {
                let outcome = run_one_search(indexer, backoff, timeout, clock, now, &query).await;
                let _ = tx.send(outcome).await;
            });
        }

        rx
    }

    pub async fn sync_feed(&self) -> FeedSyncReport {
        self.sync_feed_inner(false).await
    }

    pub async fn force_sync_feed(&self) -> FeedSyncReport {
        self.sync_feed_inner(true).await
    }

    async fn sync_feed_inner(&self, force: bool) -> FeedSyncReport {
        loop {
            let action = {
                let now = self.clock.now();
                let mut guard = self.feed_state.lock().expect("feed_state lock poisoned");
                match &*guard {
                    FeedSyncState::Fresh {
                        synced_at,
                        releases,
                    } if !force
                        && now.signed_duration_since(*synced_at) < self.feed_sync_interval =>
                    {
                        FeedSyncAction::ReturnCached(FeedSyncReport {
                            releases: releases.clone(),
                            outcomes: Vec::new(),
                            synced_at: *synced_at,
                            from_cache: true,
                        })
                    }
                    FeedSyncState::InFlight { rx } => FeedSyncAction::WaitInFlight(rx.clone()),
                    FeedSyncState::Idle | FeedSyncState::Fresh { .. } => {
                        let (tx, rx) = watch::channel(None);
                        *guard = FeedSyncState::InFlight { rx };
                        FeedSyncAction::Lead(tx)
                    }
                }
            };

            match action {
                FeedSyncAction::ReturnCached(report) => return report,
                FeedSyncAction::WaitInFlight(mut rx) => {
                    if rx.wait_for(|opt| opt.is_some()).await.is_ok()
                        && let Some(mut report) = rx.borrow().clone()
                    {
                        report.from_cache = true;
                        return report;
                    }
                }
                FeedSyncAction::Lead(tx) => {
                    return self.execute_feed_leader(tx).await;
                }
            }
        }
    }

    pub async fn run_feed_sync_loop(
        self: Arc<Self>,
        interval: Duration,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let mut ticker = tokio::time::interval(interval.max(Duration::from_millis(1)));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if *shutdown.borrow() {
                        break;
                    }
                    let _ = self.sync_feed().await;
                }
            }
        }
    }

    async fn execute_feed_leader(
        &self,
        tx: watch::Sender<Option<FeedSyncReport>>,
    ) -> FeedSyncReport {
        let mut in_flight_guard = InFlightFeedGuard {
            state: &self.feed_state,
            completed: false,
        };

        let now = self.clock.now();
        let futures = self.indexers.iter().map(|entry| {
            let indexer = Arc::clone(&entry.indexer);
            let backoff = Arc::clone(&entry.backoff);
            let timeout = entry.timeout;
            let clock = Arc::clone(&self.clock);
            async move { run_one_feed(indexer, backoff, timeout, clock, now).await }
        });

        let outcomes = join_all(futures).await;
        let releases = collect_and_dedup(&outcomes);
        let synced_at = self.clock.now();

        let report = FeedSyncReport {
            releases: releases.clone(),
            outcomes,
            synced_at,
            from_cache: false,
        };

        if let Ok(mut guard) = self.feed_state.lock() {
            *guard = FeedSyncState::Fresh {
                synced_at,
                releases,
            };
        }
        in_flight_guard.completed = true;
        let _ = tx.send(Some(report.clone()));
        report
    }
}

enum FeedSyncAction {
    ReturnCached(FeedSyncReport),
    WaitInFlight(watch::Receiver<Option<FeedSyncReport>>),
    Lead(watch::Sender<Option<FeedSyncReport>>),
}

async fn run_one_search(
    indexer: Arc<dyn Indexer>,
    backoff: Arc<Mutex<BackoffMachine>>,
    timeout: Duration,
    clock: Arc<dyn Clock>,
    now: DateTime<Utc>,
    query: &IndexerQuery,
) -> IndexerOutcome {
    let indexer_id = indexer.id().to_owned();
    let (attempt_id, is_probe) = match reserve_attempt(&backoff, now) {
        Ok(reserved) => reserved,
        Err((retry_after, cause)) => {
            return IndexerOutcome::BackedOff {
                indexer_id,
                cause,
                retry_after,
            };
        }
    };

    let mut guard = ProbeGuard {
        backoff: Arc::clone(&backoff),
        attempt_id,
        is_probe,
        settled: false,
    };

    let result = tokio::time::timeout(timeout, indexer.search(query)).await;
    let outcome = settle_outcome(
        &indexer_id,
        &backoff,
        attempt_id,
        clock.now(),
        timeout,
        result,
    );
    guard.disarm();
    outcome
}

async fn run_one_feed(
    indexer: Arc<dyn Indexer>,
    backoff: Arc<Mutex<BackoffMachine>>,
    timeout: Duration,
    clock: Arc<dyn Clock>,
    now: DateTime<Utc>,
) -> IndexerOutcome {
    let indexer_id = indexer.id().to_owned();
    let (attempt_id, is_probe) = match reserve_attempt(&backoff, now) {
        Ok(reserved) => reserved,
        Err((retry_after, cause)) => {
            return IndexerOutcome::BackedOff {
                indexer_id,
                cause,
                retry_after,
            };
        }
    };

    let mut guard = ProbeGuard {
        backoff: Arc::clone(&backoff),
        attempt_id,
        is_probe,
        settled: false,
    };

    let result = tokio::time::timeout(timeout, indexer.feed()).await;
    let outcome = settle_outcome(
        &indexer_id,
        &backoff,
        attempt_id,
        clock.now(),
        timeout,
        result,
    );
    guard.disarm();
    outcome
}

fn reserve_attempt(
    backoff: &Mutex<BackoffMachine>,
    now: DateTime<Utc>,
) -> Result<(u64, bool), (DateTime<Utc>, String)> {
    let Ok(mut guard) = backoff.lock() else {
        return Ok((0, false));
    };
    match guard.begin_attempt(now) {
        AttemptGate::Allowed { attempt_id } => Ok((attempt_id, false)),
        AttemptGate::ProbeReserved { attempt_id } => Ok((attempt_id, true)),
        AttemptGate::Blocked { retry_after, cause }
        | AttemptGate::ProbeInFlight { retry_after, cause } => Err((retry_after, cause)),
    }
}

fn settle_outcome(
    indexer_id: &str,
    backoff: &Mutex<BackoffMachine>,
    attempt_id: u64,
    now: DateTime<Utc>,
    timeout: Duration,
    result: Result<Result<Vec<IndexerRelease>, ExtensionError>, tokio::time::error::Elapsed>,
) -> IndexerOutcome {
    let attempt_opt = (attempt_id > 0).then_some(attempt_id);
    match result {
        Ok(Ok(releases)) => {
            if let Ok(mut guard) = backoff.lock() {
                guard.apply(
                    BackoffEvent::Success {
                        attempt_id: attempt_opt,
                    },
                    now,
                );
            }
            IndexerOutcome::Succeeded {
                indexer_id: indexer_id.to_owned(),
                releases,
            }
        }
        Ok(Err(err)) => {
            let (kind, cause, retry_after_secs) = classify_error(&err);
            let retry_after = record_failure(
                backoff,
                attempt_opt,
                cause.clone(),
                kind,
                retry_after_secs,
                now,
            );
            IndexerOutcome::Failed {
                indexer_id: indexer_id.to_owned(),
                cause,
                retry_after,
            }
        }
        Err(_) => {
            let cause = format!("indexer timed out after {}ms", timeout.as_millis());
            let retry_after = record_failure(
                backoff,
                attempt_opt,
                cause.clone(),
                FailureKind::Timeout,
                None,
                now,
            );
            IndexerOutcome::Failed {
                indexer_id: indexer_id.to_owned(),
                cause,
                retry_after,
            }
        }
    }
}

fn record_failure(
    backoff: &Mutex<BackoffMachine>,
    attempt_id: Option<u64>,
    cause: String,
    kind: FailureKind,
    retry_after_secs: Option<u64>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let mut guard = backoff.lock().ok()?;
    let state = guard.apply(
        BackoffEvent::Failure {
            attempt_id,
            cause,
            kind,
            retry_after_secs,
        },
        now,
    );
    match state {
        BackoffState::Degraded { next_retry_at, .. }
        | BackoffState::Tripped { next_retry_at, .. }
        | BackoffState::Probing { next_retry_at, .. } => Some(*next_retry_at),
        BackoffState::Healthy => None,
    }
}

fn collect_and_dedup(outcomes: &[IndexerOutcome]) -> Vec<IndexerRelease> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for outcome in outcomes {
        if let IndexerOutcome::Succeeded { releases, .. } = outcome {
            for r in releases {
                let key = r
                    .info_hash
                    .as_deref()
                    .map(|h| format!("ih:{}", h.to_ascii_lowercase()))
                    .unwrap_or_else(|| format!("{}:{}", r.indexer_id, r.guid));
                if seen.insert(key) {
                    out.push(r.clone());
                }
            }
        }
    }
    out
}
