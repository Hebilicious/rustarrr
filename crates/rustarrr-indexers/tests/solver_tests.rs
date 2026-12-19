use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use rustarrr_domain::{ExtensionError, Indexer};
use rustarrr_indexers::{TorznabConfig, TorznabIndexer};
use serde_json::json;
use tokio::net::TcpListener;

#[derive(Clone)]
struct CfServerState {
    solver_calls: Arc<AtomicUsize>,
    site_calls: Arc<AtomicUsize>,
    active_token: Arc<std::sync::Mutex<String>>,
    solver_down: Arc<AtomicBool>,
}

const VALID_RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel><item>
  <title>Cleared.Release.2026.1080p.WEB-DL</title>
  <guid>magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</guid>
</item></channel></rss>"#;

async fn spawn_cf_and_solver() -> (String, String, CfServerState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = CfServerState {
        solver_calls: Arc::new(AtomicUsize::new(0)),
        site_calls: Arc::new(AtomicUsize::new(0)),
        active_token: Arc::new(std::sync::Mutex::new("tok-v1".to_owned())),
        solver_down: Arc::new(AtomicBool::new(false)),
    };

    let app = Router::new()
        .route("/protected/api", get(handle_protected_site))
        .route("/solver/v1", post(handle_solver))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (
        format!("http://{addr}/protected/api"),
        format!("http://{addr}/solver"),
        state,
    )
}

async fn handle_protected_site(
    State(state): State<CfServerState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    state.site_calls.fetch_add(1, Ordering::SeqCst);
    let expected = state.active_token.lock().unwrap().clone();
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if cookie.contains(&format!("cf_clearance={expected}")) && ua == "SolverBrowser/1.0" {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/xml")],
            VALID_RSS.to_owned(),
        );
    }

    (
        StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "text/html")],
        "<html><head><title>Just a moment...</title></head><body>cf-browser-verification</body></html>".to_owned(),
    )
}

async fn handle_solver(State(state): State<CfServerState>, _body: String) -> impl IntoResponse {
    let n = state.solver_calls.fetch_add(1, Ordering::SeqCst) + 1;
    if state.solver_down.load(Ordering::SeqCst) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"status":"error","message":"browser crashed"}"#.to_owned(),
        );
    }
    let token = state.active_token.lock().unwrap().clone();
    let payload = json!({
        "status": "ok",
        "message": format!("solved #{n}"),
        "solution": {
            "url": "http://localhost/protected/api",
            "status": 200,
            "response": VALID_RSS,
            "userAgent": "SolverBrowser/1.0",
            "cookies": [
                {"name": "cf_clearance", "value": token}
            ]
        }
    });
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        payload.to_string(),
    )
}

#[tokio::test]
async fn solver_is_never_called_when_not_configured() {
    let (site_url, _solver_url, state) = spawn_cf_and_solver().await;
    let cfg = TorznabConfig::new("no-solver", site_url);
    let indexer = TorznabIndexer::new(cfg).unwrap();

    let err = indexer.feed().await.unwrap_err();
    match err {
        ExtensionError::Unavailable { message } => {
            assert!(message.to_ascii_lowercase().contains("cloudflare"));
        }
        other => panic!("expected Unavailable cloudflare error, got {other:?}"),
    }
    assert_eq!(state.solver_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn solver_reuses_clearance_cookie_until_refused_then_refreshes() {
    let (site_url, solver_url, state) = spawn_cf_and_solver().await;
    let mut cfg = TorznabConfig::new("with-solver", site_url);
    cfg.solver_url = Some(solver_url);
    let indexer = TorznabIndexer::new(cfg).unwrap();

    let r1 = indexer.feed().await.unwrap();
    assert_eq!(r1.len(), 1);
    assert_eq!(state.solver_calls.load(Ordering::SeqCst), 1);

    let r2 = indexer.feed().await.unwrap();
    let r3 = indexer.feed().await.unwrap();
    assert_eq!(r2.len(), 1);
    assert_eq!(r3.len(), 1);
    assert_eq!(state.solver_calls.load(Ordering::SeqCst), 1);

    *state.active_token.lock().unwrap() = "tok-v2".to_owned();
    let r4 = indexer.feed().await.unwrap();
    assert_eq!(r4.len(), 1);
    assert_eq!(state.solver_calls.load(Ordering::SeqCst), 2);

    let r5 = indexer.feed().await.unwrap();
    assert_eq!(r5.len(), 1);
    assert_eq!(state.solver_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn solver_outage_reports_solver_unavailable() {
    let (site_url, solver_url, state) = spawn_cf_and_solver().await;
    state.solver_down.store(true, Ordering::SeqCst);

    let mut cfg = TorznabConfig::new("down-solver", site_url);
    cfg.solver_url = Some(solver_url);
    let indexer = TorznabIndexer::new(cfg).unwrap();

    let err = indexer.feed().await.unwrap_err();
    match err {
        ExtensionError::Unavailable { message } => {
            assert!(message.to_ascii_lowercase().contains("solver"));
        }
        other => panic!("expected solver Unavailable error, got {other:?}"),
    }
}
