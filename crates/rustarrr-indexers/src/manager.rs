use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use rustarrr_domain::{ExtensionError, HealthIssue, Indexer, IndexerQuery, IndexerRelease};
use tokio::sync::mpsc;

use crate::backoff::{
    BackoffEvent, BackoffMachine, BackoffPolicy, BackoffState, FailureKind, GateDecision,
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

    pub fn set(&self, time: DateTime<Utc>) {
        if let Ok(mut guard) = self.now.lock() {
            *guard = time;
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

#[derive(Debug, Clone)]
enum FeedSyncState {
    Empty,
    Synced {
        synced_at: DateTime<Utc>,
        releases: Vec<IndexerRelease>,
    },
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
    feed_cache: Mutex<FeedSyncState>,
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
            feed_cache: Mutex::new(FeedSyncState::Empty),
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
        let now = self.clock.now();
        let futures = self.indexers.iter().map(|entry| {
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
        let now = self.clock.now();
        if let Ok(guard) = self.feed_cache.lock()
            && let FeedSyncState::Synced {
                synced_at,
                releases,
            } = &*guard
            && now.signed_duration_since(*synced_at) < self.feed_sync_interval
        {
            return FeedSyncReport {
                releases: releases.clone(),
                outcomes: Vec::new(),
                synced_at: *synced_at,
                from_cache: true,
            };
        }

        self.force_sync_feed().await
    }

    pub async fn force_sync_feed(&self) -> FeedSyncReport {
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

        if let Ok(mut guard) = self.feed_cache.lock() {
            *guard = FeedSyncState::Synced {
                synced_at,
                releases: releases.clone(),
            };
        }

        FeedSyncReport {
            releases,
            outcomes,
            synced_at,
            from_cache: false,
        }
    }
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
    if let Ok(guard) = backoff.lock()
        && let GateDecision::Blocked { retry_after, cause } = guard.gate(now)
    {
        return IndexerOutcome::BackedOff {
            indexer_id,
            cause,
            retry_after,
        };
    }

    let result = tokio::time::timeout(timeout, indexer.search(query)).await;
    settle_outcome(&indexer_id, &backoff, clock.now(), timeout, result)
}

async fn run_one_feed(
    indexer: Arc<dyn Indexer>,
    backoff: Arc<Mutex<BackoffMachine>>,
    timeout: Duration,
    clock: Arc<dyn Clock>,
    now: DateTime<Utc>,
) -> IndexerOutcome {
    let indexer_id = indexer.id().to_owned();
    if let Ok(guard) = backoff.lock()
        && let GateDecision::Blocked { retry_after, cause } = guard.gate(now)
    {
        return IndexerOutcome::BackedOff {
            indexer_id,
            cause,
            retry_after,
        };
    }

    let result = tokio::time::timeout(timeout, indexer.feed()).await;
    settle_outcome(&indexer_id, &backoff, clock.now(), timeout, result)
}

fn settle_outcome(
    indexer_id: &str,
    backoff: &Mutex<BackoffMachine>,
    now: DateTime<Utc>,
    timeout: Duration,
    result: Result<Result<Vec<IndexerRelease>, ExtensionError>, tokio::time::error::Elapsed>,
) -> IndexerOutcome {
    match result {
        Ok(Ok(releases)) => {
            if let Ok(mut guard) = backoff.lock() {
                guard.apply(BackoffEvent::Success, now);
            }
            IndexerOutcome::Succeeded {
                indexer_id: indexer_id.to_owned(),
                releases,
            }
        }
        Ok(Err(err)) => {
            let (kind, cause, retry_after_secs) = classify_error(&err);
            let retry_after = record_failure(backoff, cause.clone(), kind, retry_after_secs, now);
            IndexerOutcome::Failed {
                indexer_id: indexer_id.to_owned(),
                cause,
                retry_after,
            }
        }
        Err(_) => {
            let cause = format!("indexer timed out after {}ms", timeout.as_millis());
            let retry_after =
                record_failure(backoff, cause.clone(), FailureKind::Timeout, None, now);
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
    cause: String,
    kind: FailureKind,
    retry_after_secs: Option<u64>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let mut guard = backoff.lock().ok()?;
    let state = guard.apply(
        BackoffEvent::Failure {
            cause,
            kind,
            retry_after_secs,
        },
        now,
    );
    match state {
        BackoffState::Degraded { next_retry_at, .. }
        | BackoffState::Tripped { next_retry_at, .. } => Some(*next_retry_at),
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
