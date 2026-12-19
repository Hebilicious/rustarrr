use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use futures::future::join_all;
use rustarrr_domain::{HealthSeverity, IndexerQuery};
use rustarrr_indexers::{
    BackoffPolicy, BackoffState, IndexerManager, IndexerOutcome, ManualClock, TorznabConfig,
    TorznabIndexer,
};
use tokio::net::TcpListener;
use tokio::sync::{oneshot, watch};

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
    stalled_started: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    stalled_release_rx: watch::Receiver<bool>,
    gated_feed_hits: Arc<AtomicUsize>,
    gated_feed_started: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    gated_feed_release_rx: watch::Receiver<bool>,
}

struct ServerHandles {
    base_url: String,
    state: ServerState,
    stalled_started_rx: oneshot::Receiver<()>,
    stalled_release_tx: watch::Sender<bool>,
    gated_feed_started_rx: oneshot::Receiver<()>,
    gated_feed_release_tx: watch::Sender<bool>,
}

async fn spawn_manager_test_server() -> ServerHandles {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stalled_started_tx, stalled_started_rx) = oneshot::channel();
    let (stalled_release_tx, stalled_release_rx) = watch::channel(false);
    let (gated_feed_started_tx, gated_feed_started_rx) = oneshot::channel();
    let (gated_feed_release_tx, gated_feed_release_rx) = watch::channel(false);

    let state = ServerState {
        healthy_hits: Arc::new(AtomicUsize::new(0)),
        failing_hits: Arc::new(AtomicUsize::new(0)),
        failing_should_fail: Arc::new(AtomicBool::new(true)),
        stalled_started: Arc::new(Mutex::new(Some(stalled_started_tx))),
        stalled_release_rx,
        gated_feed_hits: Arc::new(AtomicUsize::new(0)),
        gated_feed_started: Arc::new(Mutex::new(Some(gated_feed_started_tx))),
        gated_feed_release_rx,
    };

    let app = Router::new()
        .route("/healthy/api", get(handle_healthy))
        .route("/failing/api", get(handle_failing))
        .route("/stalled/api", get(handle_stalled))
        .route("/gated-feed/api", get(handle_gated_feed))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    ServerHandles {
        base_url: format!("http://{addr}"),
        state,
        stalled_started_rx,
        stalled_release_tx,
        gated_feed_started_rx,
        gated_feed_release_tx,
    }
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
    if let Some(tx) = state.stalled_started.lock().unwrap().take() {
        let _ = tx.send(());
    }
    let mut rx = state.stalled_release_rx.clone();
    let _ = rx.wait_for(|released| *released).await;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        HEALTHY_RSS,
    )
}

async fn handle_gated_feed(State(state): State<ServerState>) -> impl IntoResponse {
    state.gated_feed_hits.fetch_add(1, Ordering::SeqCst);
    if let Some(tx) = state.gated_feed_started.lock().unwrap().take() {
        let _ = tx.send(());
    }
    let mut rx = state.gated_feed_release_rx.clone();
    let _ = rx.wait_for(|released| *released).await;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        HEALTHY_RSS,
    )
}

#[tokio::test]
async fn stalled_indexer_never_delays_healthy_indexer_and_failing_indexer_backs_off() {
    let handles = spawn_manager_test_server().await;
    let base = handles.base_url;
    let state = handles.state;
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

    tokio::time::timeout(Duration::from_secs(5), handles.stalled_started_rx)
        .await
        .expect("stalled request must reach server")
        .unwrap();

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

    handles.stalled_release_tx.send(true).unwrap();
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
async fn shared_15_minute_rss_feed_sync_coalesces_concurrent_and_repeated_callers() {
    let handles = spawn_manager_test_server().await;
    let base = handles.base_url;
    let state = handles.state;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 19, 14, 0, 0).unwrap();
    let clock = Arc::new(ManualClock::new(t0));

    let gated = Arc::new(
        TorznabIndexer::new(TorznabConfig::new(
            "gated",
            format!("{base}/gated-feed/api"),
        ))
        .unwrap(),
    );
    let mut manager = IndexerManager::with_clock(
        BackoffPolicy::default(),
        Duration::from_secs(5),
        ChronoDuration::minutes(15),
        clock.clone(),
    );
    manager.register(gated);
    let manager = Arc::new(manager);

    let mut tasks = Vec::new();
    for _ in 0..5 {
        let mgr = Arc::clone(&manager);
        tasks.push(tokio::spawn(async move { mgr.sync_feed().await }));
    }

    tokio::time::timeout(Duration::from_secs(5), handles.gated_feed_started_rx)
        .await
        .expect("leader feed request must reach server")
        .unwrap();
    handles.gated_feed_release_tx.send(true).unwrap();

    let results = join_all(tasks).await;
    assert_eq!(state.gated_feed_hits.load(Ordering::SeqCst), 1);
    let leader_count = results
        .iter()
        .filter(|r| !r.as_ref().unwrap().from_cache)
        .count();
    assert_eq!(leader_count, 1);
    for res in &results {
        assert_eq!(res.as_ref().unwrap().releases.len(), 1);
    }

    clock.advance(ChronoDuration::minutes(14));
    let cached = manager.sync_feed().await;
    assert!(cached.from_cache);
    assert_eq!(cached.releases.len(), 1);
    assert_eq!(state.gated_feed_hits.load(Ordering::SeqCst), 1);

    clock.advance(ChronoDuration::minutes(2));
    let refreshed = manager.sync_feed().await;
    assert!(!refreshed.from_cache);
    assert_eq!(refreshed.releases.len(), 1);
    assert_eq!(state.gated_feed_hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn scheduled_feed_sync_loop_executes_and_shuts_down_cleanly() {
    let handles = spawn_manager_test_server().await;
    let base = handles.base_url;
    let state = handles.state;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 19, 15, 0, 0).unwrap();
    let clock = Arc::new(ManualClock::new(t0));

    let healthy = Arc::new(
        TorznabIndexer::new(TorznabConfig::new("healthy", format!("{base}/healthy/api"))).unwrap(),
    );
    let mut manager = IndexerManager::with_clock(
        BackoffPolicy::default(),
        Duration::from_secs(5),
        ChronoDuration::minutes(15),
        clock,
    );
    manager.register(healthy);
    let manager = Arc::new(manager);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let loop_handle = tokio::spawn(
        Arc::clone(&manager).run_feed_sync_loop(Duration::from_secs(900), shutdown_rx),
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        while state.healthy_hits.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("initial scheduled feed sync should execute");

    shutdown_tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), loop_handle)
        .await
        .expect("feed sync loop should exit promptly on shutdown")
        .unwrap();
}
