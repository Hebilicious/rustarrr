use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post, put};
use axum::{Form, Json, Router};
use rustarrr_domain::{DownloadClient, DownloadProtocol, DownloadRequest, ExtensionError};
use rustarrr_download::{
    DownloadFailureCause, DownloadOrchestrator, OrchestratorState, QBittorrentClient,
    QBittorrentConfig, RealDebridClient, RealDebridConfig, StartDownloadSpec,
};
use rustarrr_store::Store;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

#[derive(Clone)]
struct MockRdTorrent {
    id: String,
    filename: String,
    status: String,
    progress: f64,
    bytes: u64,
    files: Vec<Value>,
    selected_files: Option<String>,
    links: Vec<String>,
    error: Option<String>,
    error_code: Option<i32>,
}

struct MockRdState {
    expected_token: String,
    base_url: String,
    add_magnet_mode: String,
    torrents: HashMap<String, MockRdTorrent>,
    deleted_ids: Vec<String>,
    unrestrict_mode: String,
    payload_bytes: Vec<u8>,
}

#[derive(Clone)]
struct SharedRdState {
    inner: Arc<Mutex<MockRdState>>,
    add_magnet_calls: Arc<AtomicUsize>,
    add_torrent_calls: Arc<AtomicUsize>,
    select_files_calls: Arc<AtomicUsize>,
}

fn check_bearer(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {expected}"))
}

async fn rd_add_magnet(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    state.add_magnet_calls.fetch_add(1, Ordering::SeqCst);
    let mut guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(
                json!({ "error": format!("bad_token {}", guard.expected_token), "error_code": 8 }),
            ),
        );
    }

    match guard.add_magnet_mode.as_str() {
        "infringing_35" => {
            return (
                StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
                Json(json!({ "error": "infringing_file", "error_code": 35 })),
            );
        }
        "magnet_conversion" => {
            let id = "RD_MAGNET_STALL".to_owned();
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Stalled.Release.1080p.mkv".to_owned(),
                    status: "magnet_conversion".to_owned(),
                    progress: 0.0,
                    bytes: 0,
                    files: vec![],
                    selected_files: None,
                    links: vec![],
                    error: None,
                    error_code: None,
                },
            );
            return (
                StatusCode::CREATED,
                Json(
                    json!({ "id": id, "uri": format!("{}/torrents/info/{}", guard.base_url, id) }),
                ),
            );
        }
        "virus_on_info" => {
            let id = "RD_VIRUS_1".to_owned();
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Dmca.Movie.2025.1080p.mkv".to_owned(),
                    status: "virus".to_owned(),
                    progress: 0.0,
                    bytes: 1_500_000_000,
                    files: vec![],
                    selected_files: None,
                    links: vec![],
                    error: Some("infringing_file".to_owned()),
                    error_code: Some(35),
                },
            );
            return (
                StatusCode::CREATED,
                Json(
                    json!({ "id": id, "uri": format!("{}/torrents/info/{}", guard.base_url, id) }),
                ),
            );
        }
        _ => {}
    }

    let _magnet = form.get("magnet").cloned().unwrap_or_default();
    let id = "RD_OK_1".to_owned();
    let payload_len = guard.payload_bytes.len() as u64;
    let base_url = guard.base_url.clone();
    guard.torrents.insert(
        id.clone(),
        MockRdTorrent {
            id: id.clone(),
            filename: "Frieren.S01E01.1080p.WEB-DL.mkv".to_owned(),
            status: "waiting_files_selection".to_owned(),
            progress: 0.0,
            bytes: payload_len,
            files: vec![
                json!({ "id": 1, "path": "/README.txt", "bytes": 420, "selected": 0 }),
                json!({ "id": 2, "path": "/release.nfo", "bytes": 1200, "selected": 0 }),
                json!({ "id": 3, "path": "/Sample/Frieren.S01E01.sample.mkv", "bytes": 12_000_000, "selected": 0 }),
                json!({ "id": 4, "path": "/Frieren.S01E01.1080p.WEB-DL.mkv", "bytes": 1_400_000_000u64, "selected": 0 }),
            ],
            selected_files: None,
            links: vec![format!("{base_url}/hoster/frieren-ep1")],
            error: None,
            error_code: None,
        },
    );
    (
        StatusCode::CREATED,
        Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
    )
}

async fn rd_add_torrent(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    state.add_torrent_calls.fetch_add(1, Ordering::SeqCst);
    let mut guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "bad_token", "error_code": 8 })),
        );
    }
    assert!(!body.is_empty());
    let id = "RD_TORRENT_BYTES_1".to_owned();
    let base_url = guard.base_url.clone();
    let payload_len = guard.payload_bytes.len() as u64;
    guard.torrents.insert(
        id.clone(),
        MockRdTorrent {
            id: id.clone(),
            filename: "Movie.FromBytes.mkv".to_owned(),
            status: "downloaded".to_owned(),
            progress: 100.0,
            bytes: payload_len,
            files: vec![],
            selected_files: Some("1".to_owned()),
            links: vec![format!("{base_url}/hoster/from-bytes")],
            error: None,
            error_code: None,
        },
    );
    (
        StatusCode::CREATED,
        Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
    )
}

async fn rd_info(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    let mut guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "bad_token", "error_code": 8 })),
        );
    }
    let Some(t) = guard.torrents.get_mut(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "unknown_ressource", "error_code": 7 })),
        );
    };
    let resp = json!({
        "id": t.id,
        "filename": t.filename,
        "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "bytes": t.bytes,
        "status": t.status,
        "progress": t.progress,
        "files": t.files,
        "links": t.links,
        "error": t.error,
        "error_code": t.error_code,
    });
    if t.status == "downloading" {
        t.status = "downloaded".to_owned();
        t.progress = 100.0;
    }
    (StatusCode::OK, Json(resp))
}

async fn rd_select_files(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    state.select_files_calls.fetch_add(1, Ordering::SeqCst);
    let mut guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return StatusCode::UNAUTHORIZED;
    }
    if let Some(t) = guard.torrents.get_mut(&id) {
        t.selected_files = form.get("files").cloned();
        t.status = "downloading".to_owned();
        t.progress = 50.0;
        return StatusCode::NO_CONTENT;
    }
    StatusCode::NOT_FOUND
}

async fn rd_unrestrict(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    Form(_form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "bad_token", "error_code": 8 })),
        );
    }
    if guard.unrestrict_mode == "infringing" {
        return (
            StatusCode::UNAVAILABLE_FOR_LEGAL_REASONS,
            Json(json!({ "error": "infringing_file", "error_code": 35 })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": "UNRESTRICT_1",
            "filename": "Frieren.S01E01.1080p.WEB-DL.mkv",
            "filesize": guard.payload_bytes.len(),
            "download": format!("{}/cdn/frieren.mkv", guard.base_url),
        })),
    )
}

async fn rd_delete(
    State(state): State<SharedRdState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return StatusCode::UNAUTHORIZED;
    }
    guard.deleted_ids.push(id.clone());
    guard.torrents.remove(&id);
    StatusCode::NO_CONTENT
}

async fn rd_cdn_download(State(state): State<SharedRdState>) -> (StatusCode, Bytes) {
    let guard = state.inner.lock().await;
    (StatusCode::OK, Bytes::from(guard.payload_bytes.clone()))
}

async fn spawn_mock_rd(
    token: &str,
    add_magnet_mode: &str,
    payload: Vec<u8>,
) -> (String, SharedRdState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let state = SharedRdState {
        inner: Arc::new(Mutex::new(MockRdState {
            expected_token: token.to_owned(),
            base_url: base_url.clone(),
            add_magnet_mode: add_magnet_mode.to_owned(),
            torrents: HashMap::new(),
            deleted_ids: Vec::new(),
            unrestrict_mode: "ok".to_owned(),
            payload_bytes: payload,
        })),
        add_magnet_calls: Arc::new(AtomicUsize::new(0)),
        add_torrent_calls: Arc::new(AtomicUsize::new(0)),
        select_files_calls: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route("/torrents/addMagnet", post(rd_add_magnet))
        .route("/torrents/addTorrent", put(rd_add_torrent))
        .route("/torrents/info/{id}", get(rd_info))
        .route("/torrents/selectFiles/{id}", post(rd_select_files))
        .route("/torrents/delete/{id}", delete(rd_delete))
        .route("/unrestrict/link", post(rd_unrestrict))
        .route("/cdn/frieren.mkv", get(rd_cdn_download))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (base_url, state)
}

#[derive(Clone, Default)]
struct MockQbitFallbackState {
    added_magnets: Arc<Mutex<Vec<String>>>,
}

async fn spawn_mock_qbit_fallback() -> (String, MockQbitFallbackState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = MockQbitFallbackState::default();

    let app = Router::new()
        .route(
            "/api/v2/auth/login",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("set-cookie", "SID=fallback-sid-123; Path=/".parse().unwrap());
                (StatusCode::OK, headers, "Ok.")
            }),
        )
        .route(
            "/api/v2/torrents/add",
            post(
                |State(st): State<MockQbitFallbackState>, mut mp: axum::extract::Multipart| async move {
                    while let Ok(Some(field)) = mp.next_field().await {
                        if field.name() == Some("urls")
                            && let Ok(text) = field.text().await
                        {
                            st.added_magnets.lock().await.push(text);
                        }
                    }
                    (StatusCode::OK, "Ok.")
                },
            ),
        )
        .route(
            "/api/v2/torrents/info",
            get(|| async {
                Json(json!([{
                    "hash": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "name": "Dmca.Movie.2025.1080p.mkv",
                    "state": "downloading",
                    "progress": 0.4,
                    "size": 1000,
                    "total_size": 1000,
                    "downloaded": 400,
                    "completed": 400,
                    "uploaded": 0,
                    "ratio": 0.0,
                    "seeding_time": 0,
                    "content_path": "/downloads/Dmca.Movie.2025.1080p.mkv"
                }]))
            }),
        )
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{addr}"), state)
}

#[tokio::test]
async fn real_debrid_full_lifecycle_selects_only_video_and_downloads_atomically() {
    let dir = TempDir::new().unwrap();
    let payload = b"synthetic-mkv-video-stream-payload-0123456789".to_vec();
    let (base_url, rd_state) = spawn_mock_rd("rd-secret-token-xyz", "ok", payload.clone()).await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-secret-token-xyz", dir.path()).with_base_url(base_url),
        )
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_real_debrid(rd);

    let req = DownloadRequest {
        release_guid: "rel-frieren-1".to_owned(),
        title: "Frieren.S01E01.1080p.WEB-DL.mkv".to_owned(),
        magnet_uri: Some("magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        torrent_url: None,
        info_hash: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
        save_dir: Some(dir.path().to_string_lossy().into_owned()),
        sequential: false,
    };

    let snap = orch
        .start_download(StartDownloadSpec::new(
            "dl_rd_ok",
            DownloadProtocol::RealDebrid,
            req,
        ))
        .await
        .unwrap();
    assert_eq!(snap.state, OrchestratorState::WaitingCache);
    assert_eq!(snap.external_id.as_deref(), Some("RD_OK_1"));

    let snap = orch.poll_download("dl_rd_ok").await.unwrap();
    assert_eq!(snap.state, OrchestratorState::WaitingCache);
    {
        let guard = rd_state.inner.lock().await;
        assert_eq!(
            guard.torrents["RD_OK_1"].selected_files.as_deref(),
            Some("4")
        );
    }

    let snap = orch.poll_download("dl_rd_ok").await.unwrap();
    assert_eq!(snap.state, OrchestratorState::WaitingCache);
    assert_eq!(snap.progress_bps, 5000);

    let snap = orch.poll_download("dl_rd_ok").await.unwrap();
    assert_eq!(snap.state, OrchestratorState::Completed);
    let out_path = snap.output_path.expect("output path set");
    let written = tokio::fs::read(&out_path).await.unwrap();
    assert_eq!(written, payload);

    let mut entries = tokio::fs::read_dir(dir.path()).await.unwrap();
    while let Some(entry) = entries.next_entry().await.unwrap() {
        let name = entry.file_name().to_string_lossy().into_owned();
        assert!(!name.ends_with(".part"), "unexpected temp file {name}");
    }
}

#[tokio::test]
async fn real_debrid_infringing_automatically_reroutes_to_bittorrent_and_persists() {
    let dir = TempDir::new().unwrap();
    let (rd_url, rd_state) = spawn_mock_rd("rd-token-reroute", "virus_on_info", vec![]).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-reroute", dir.path()).with_base_url(rd_url),
        )
        .unwrap(),
    );
    let qbit = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(qbit_url, "admin", "pass")).unwrap(),
    );

    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store.clone(), dir.path())
        .with_real_debrid(rd)
        .with_qbittorrent(qbit)
        .with_fallback_protocol(Some(DownloadProtocol::QBittorrent));

    let magnet = "magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned();
    let req = DownloadRequest {
        release_guid: "rel-dmca-1".to_owned(),
        title: "Dmca.Movie.2025.1080p.mkv".to_owned(),
        magnet_uri: Some(magnet.clone()),
        torrent_url: None,
        info_hash: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()),
        save_dir: Some(dir.path().to_string_lossy().into_owned()),
        sequential: false,
    };

    let snap = orch
        .start_download(StartDownloadSpec::new(
            "dl_dmca_1",
            DownloadProtocol::RealDebrid,
            req,
        ))
        .await
        .unwrap();
    assert_eq!(snap.protocol, DownloadProtocol::RealDebrid);

    let rerouted = orch.poll_download("dl_dmca_1").await.unwrap();
    assert_eq!(rerouted.protocol, DownloadProtocol::QBittorrent);
    assert_eq!(rerouted.rerouted_from, Some(DownloadProtocol::RealDebrid));
    assert_eq!(rerouted.state, OrchestratorState::Active);
    assert!(matches!(
        rerouted.failure_cause,
        Some(DownloadFailureCause::Infringing { code: Some(35), .. })
    ));

    assert_eq!(qbit_state.added_magnets.lock().await.as_slice(), &[magnet]);
    assert!(
        rd_state
            .inner
            .lock()
            .await
            .deleted_ids
            .contains(&"RD_VIRUS_1".to_owned())
    );

    let persisted = store
        .get_download_checkpoint("dl_dmca_1")
        .await
        .unwrap()
        .expect("checkpoint persisted");
    assert_eq!(persisted.item.protocol, DownloadProtocol::QBittorrent);
    assert_eq!(persisted.rerouted_from, Some(DownloadProtocol::RealDebrid));
}

#[tokio::test]
async fn real_debrid_magnet_conversion_stalled_never_reroutes_to_bittorrent() {
    let dir = TempDir::new().unwrap();
    let (rd_url, _rd_state) = spawn_mock_rd("rd-token-stall", "magnet_conversion", vec![]).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-stall", dir.path())
                .with_base_url(rd_url)
                .with_max_magnet_conversion_polls(3),
        )
        .unwrap(),
    );
    let qbit = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(qbit_url, "admin", "pass")).unwrap(),
    );

    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store.clone(), dir.path())
        .with_real_debrid(rd)
        .with_qbittorrent(qbit)
        .with_fallback_protocol(Some(DownloadProtocol::QBittorrent));

    let req = DownloadRequest {
        release_guid: "rel-stall-1".to_owned(),
        title: "Stalled.Release.1080p.mkv".to_owned(),
        magnet_uri: Some("magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc".to_owned()),
        torrent_url: None,
        info_hash: Some("cccccccccccccccccccccccccccccccccccccccc".to_owned()),
        save_dir: None,
        sequential: false,
    };

    let _ = orch
        .start_download(StartDownloadSpec::new(
            "dl_stall_1",
            DownloadProtocol::RealDebrid,
            req,
        ))
        .await
        .unwrap();

    let s1 = orch.poll_download("dl_stall_1").await.unwrap();
    assert_eq!(s1.state, OrchestratorState::WaitingCache);
    assert_eq!(s1.protocol, DownloadProtocol::RealDebrid);

    let s2 = orch.poll_download("dl_stall_1").await.unwrap();
    assert_eq!(s2.state, OrchestratorState::WaitingCache);
    assert_eq!(s2.protocol, DownloadProtocol::RealDebrid);

    let s3 = orch.poll_download("dl_stall_1").await.unwrap();
    assert_eq!(s3.state, OrchestratorState::Failed);
    assert_eq!(s3.protocol, DownloadProtocol::RealDebrid);
    assert_eq!(s3.rerouted_from, None);
    assert!(matches!(
        s3.failure_cause,
        Some(DownloadFailureCause::MagnetConversionStalled { .. })
    ));
    assert!(
        qbit_state.added_magnets.lock().await.is_empty(),
        "stalled magnet_conversion must NEVER reroute to BitTorrent"
    );
}

#[tokio::test]
async fn real_debrid_redacts_api_token_in_debug_and_errors() {
    let dir = TempDir::new().unwrap();
    let secret = "super-secret-rd-bearer-9999";
    let (rd_url, _rd_state) = spawn_mock_rd("different-valid-token", "ok", vec![]).await;

    let cfg = RealDebridConfig::new(secret, dir.path()).with_base_url(rd_url);
    let cfg_debug = format!("{cfg:?}");
    assert!(!cfg_debug.contains(secret));
    assert!(cfg_debug.contains("[REDACTED]"));

    let client = RealDebridClient::new(cfg).unwrap();
    let client_debug = format!("{client:?}");
    assert!(!client_debug.contains(secret));

    let err = client
        .submit(&DownloadRequest {
            release_guid: "g1".to_owned(),
            title: "T".to_owned(),
            magnet_uri: Some(
                "magnet:?xt=urn:btih:dddddddddddddddddddddddddddddddddddddddd".to_owned(),
            ),
            torrent_url: None,
            info_hash: None,
            save_dir: None,
            sequential: false,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, ExtensionError::Unauthorized { .. }));
    let err_str = format!("{err:?} {err}");
    assert!(!err_str.contains(secret));
}
