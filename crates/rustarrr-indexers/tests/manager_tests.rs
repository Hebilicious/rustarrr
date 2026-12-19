use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use rustarrr_domain::{HealthSeverity, IndexerQuery};
use rustarrr_indexers::{
    BackoffPolicy, BackoffState, IndexerManager, IndexerOutcome, ManualClock, TorznabConfig,
    TorznabIndexer,
};
use tokio::net::TcpListener;
use tokio::sync::Notify;

const HEALTHY_RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><item>
  <title>Healthy.Show.S01E01.1080p.WEB-DL</title>
  <guid>magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</guid>
</item></channel></rss>"#;

#[derive(Clone)]
struct ServerState {
    healthy_hits: Arc<AtomicUsize>,
    failing_hits: Arc<AtomicUsize>,
    failing_should_fail: Arc<AtomicBool>,
    stalled_started: Arc<Notify>,
    stalled_release: Arc<Notify>,
}

async fn spawn_manager_test_server() -> (String, ServerState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ServerState {
        healthy_hits: Arc::new(AtomicUsize::new(0)),
        failing_hits: Arc::new(AtomicUsize::new(0)),
        failing_should_fail: Arc::new(AtomicBool::new(true)),
        stalled_started: Arc::new(Notify::new()),
        stalled_release: Arc::new(Notify::new()),
    };

    let app = Router::new()
        .route("/healthy/api", get(handle_healthy))
        .route("/failing/api", get(handle_failing))
        .route("/stalled/api", get(handle_stalled))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{addr}"), state)
}

async fn handle_healthy(State(state): State<ServerState>) -> impl IntoResponse {
    state.healthy_hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        HEALTHY_RSS,
    )
}

async fn handle_failing(State(state): State<ServerState>) -> impl IntoResponse {
    state.failing_hits.fetch_add(1, Ordering::SeqCst);
    if state.failing_should_fail.load(Ordering::SeqCst) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [
                (header::CONTENT_TYPE, HeaderValue::from_static("text/plain")),
                (header::RETRY_AFTER, HeaderValue::from_static("120")),
            ],
            "rate limit exceeded",
        );
    }
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/xml"),
            ),
            (header::RETRY_AFTER, HeaderValue::from_static("0")),
        ],
        HEALTHY_RSS,
    )
}

async fn handle_stalled(State(state): State<ServerState>) -> impl IntoResponse {
    state.stalled_started.notify_one();
    state.stalled_release.notified().await;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        HEALTHY_RSS,
    )
}

#[tokio::test]
async fn stalled_indexer_never_delays_healthy_indexer_and_failing_indexer_backs_off() {
    let (base, state) = spawn_manager_test_server().await;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 19, 12, 0, 0).unwrap();
    let clock = Arc::new(ManualClock::new(t0));

    let healthy = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("healthy", format!("{base}/healthy/api"))).unwrap(),
    );
    let stalled = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("stalled", format!("{base}/stalled/api"))).unwrap(),
    );
    let failing = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("failing", format!("{base}/failing/api"))).unwrap(),
    );

    let mut manager = IndexerManager::with_clock(
        BackoffPolicy {
            base_delay_secs: 30,
            max_delay_secs: 3600,
            trip_threshold: 2,
        },
        Duration::from_secs(30),
        ChronoDuration::minutes(15),
        clock.clone(),
    );
    manager.register(healthy);
    manager.register(stalled);
    manager.register(failing);

    let mut rx = manager.search_stream(IndexerQuery {
        text: Some("Healthy".to_owned()),
        ..Default::default()
    });

    let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("first outcome must not wait on stalled indexer")
        .unwrap();
    let second = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("second outcome must not wait on stalled indexer")
        .unwrap();

    let settled = [first, second];
    assert!(settled.iter().any(|o| matches!(
        o,
        IndexerOutcome::Succeeded { indexer_id, releases } if indexer_id == "healthy" && releases.len() == 1
    )));
    assert!(settled.iter().any(|o| matches!(
        o,
        IndexerOutcome::Failed { indexer_id, .. } if indexer_id == "failing"
    )));

    state.stalled_release.notify_waiters();
    let third = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("stalled should finish once released")
        .unwrap();
    assert!(matches!(
        third,
        IndexerOutcome::Succeeded { indexer_id, .. } if indexer_id == "stalled"
    ));

    let issues = manager.health_issues();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].component, "indexer:failing");
    assert_eq!(issues[0].severity, HealthSeverity::Warning);
    assert!(issues[0].cause.contains("429"));
    assert_eq!(
        issues[0].retry_after,
        Some(t0 + ChronoDuration::seconds(120))
    );

    let hits_before = state.failing_hits.load(Ordering::SeqCst);
    clock.advance(ChronoDuration::seconds(60));
    state.stalled_release.notify_waiters();

    let mut manager_no_stall = IndexerManager::with_clock(
        BackoffPolicy {
            base_delay_secs: 30,
            max_delay_secs: 3600,
            trip_threshold: 2,
        },
        Duration::from_secs(5),
        ChronoDuration::minutes(15),
        clock.clone(),
    );
    let healthy2 = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("healthy", format!("{base}/healthy/api"))).unwrap(),
    );
    let failing2 = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("failing", format!("{base}/failing/api"))).unwrap(),
    );
    manager_no_stall.register(healthy2);
    manager_no_stall.register(failing2);

    let r1 = manager_no_stall.search(&IndexerQuery::default()).await;
    assert_eq!(r1.releases.len(), 1);
    assert_eq!(state.failing_hits.load(Ordering::SeqCst), hits_before + 1);

    clock.advance(ChronoDuration::seconds(30));
    let r2 = manager_no_stall.search(&IndexerQuery::default()).await;
    assert_eq!(r2.releases.len(), 1);
    assert_eq!(state.failing_hits.load(Ordering::SeqCst), hits_before + 1);
    assert!(r2.outcomes.iter().any(|o| matches!(
        o,
        IndexerOutcome::BackedOff { indexer_id, .. } if indexer_id == "failing"
    )));

    clock.advance(ChronoDuration::seconds(95));
    let _ = manager_no_stall.search(&IndexerQuery::default()).await;
    assert!(matches!(
        manager_no_stall.backoff_state("failing"),
        Some(BackoffState::Tripped {
            consecutive_failures: 2,
            ..
        })
    ));
    let issues = manager_no_stall.health_issues();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].severity, HealthSeverity::Error);

    state.failing_should_fail.store(false, Ordering::SeqCst);
    clock.advance(ChronoDuration::seconds(130));
    let _ = manager_no_stall.search(&IndexerQuery::default()).await;
    assert_eq!(
        manager_no_stall.backoff_state("failing"),
        Some(BackoffState::Healthy)
    );
    assert!(manager_no_stall.health_issues().is_empty());
}

#[tokio::test]
async fn shared_15_minute_rss_feed_sync_deduplicates_requests_across_callers() {
    let (base, state) = spawn_manager_test_server().await;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 19, 14, 0, 0).unwrap();
    let clock = Arc::new(ManualClock::new(t0));

    let healthy = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("healthy", format!("{base}/healthy/api"))).unwrap(),
    );
    let mut manager = IndexerManager::with_clock(
        BackoffPolicy::default(),
        Duration::from_secs(5),
        ChronoDuration::minutes(15),
        clock.clone(),
    );
    manager.register(healthy);

    let first = manager.sync_feed().await;
    assert!(!first.from_cache);
    assert_eq!(first.releases.len(), 1);
    assert_eq!(state.healthy_hits.load(Ordering::SeqCst), 1);

    clock.advance(ChronoDuration::minutes(14));
    let second = manager.sync_feed().await;
    assert!(second.from_cache);
    assert_eq!(second.releases.len(), 1);
    assert_eq!(state.healthy_hits.load(Ordering::SeqCst), 1);

    clock.advance(ChronoDuration::minutes(2));
    let third = manager.sync_feed().await;
    assert!(!third.from_cache);
    assert_eq!(third.releases.len(), 1);
    assert_eq!(state.healthy_hits.load(Ordering::SeqCst), 2);
}
