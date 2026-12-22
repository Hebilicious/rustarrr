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
    DownloadFailureCause, DownloadOrchestrator, OrchestratorState, PayloadExpectation,
    QBittorrentClient, QBittorrentConfig, RdUnrestrictedLink, RealDebridClient, RealDebridConfig,
    StartDownloadSpec,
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
    cdn_files: HashMap<String, Vec<u8>>,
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

    let base_url = guard.base_url.clone();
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
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        "infringing_on_info" => {
            let id = "RD_DMCA_1".to_owned();
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Dmca.Movie.2025.1080p.mkv".to_owned(),
                    status: "infringing".to_owned(),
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
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        "virus_on_info" => {
            let id = "RD_VIRUS_1".to_owned();
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Malware.Flagged.Release.mkv".to_owned(),
                    status: "virus".to_owned(),
                    progress: 0.0,
                    bytes: 1_500_000_000,
                    files: vec![],
                    selected_files: None,
                    links: vec![],
                    error: None,
                    error_code: None,
                },
            );
            return (
                StatusCode::CREATED,
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        "duplicate_basenames" => {
            let id = "RD_DUP_NAMES".to_owned();
            let a_len = guard.cdn_files.get("dup_a.mkv").map_or(0, Vec::len) as u64;
            let b_len = guard.cdn_files.get("dup_b.mkv").map_or(0, Vec::len) as u64;
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Colliding.Basenames".to_owned(),
                    status: "downloaded".to_owned(),
                    progress: 100.0,
                    bytes: a_len + b_len,
                    files: vec![],
                    selected_files: Some("1,2".to_owned()),
                    links: vec![
                        format!("{base_url}/hoster/dup_a"),
                        format!("{base_url}/hoster/dup_b"),
                    ],
                    error: None,
                    error_code: None,
                },
            );
            return (
                StatusCode::CREATED,
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        "season_pack" => {
            let id = "RD_PACK_1".to_owned();
            let ep1_len = guard.cdn_files.get("ep1.mkv").map_or(0, Vec::len) as u64;
            let ep2_len = guard.cdn_files.get("ep2.mkv").map_or(0, Vec::len) as u64;
            guard.torrents.insert(
                id.clone(),
                MockRdTorrent {
                    id: id.clone(),
                    filename: "Frieren.S01.1080p.WEB-DL".to_owned(),
                    status: "waiting_files_selection".to_owned(),
                    progress: 0.0,
                    bytes: ep1_len + ep2_len,
                    files: vec![
                        json!({ "id": 1, "path": "/pack.nfo", "bytes": 512, "selected": 0 }),
                        json!({ "id": 2, "path": "/Sample/sample.mkv", "bytes": 10_000_000, "selected": 0 }),
                        json!({ "id": 3, "path": "/Frieren.S01E01.mkv", "bytes": 1_200_000_000u64, "selected": 0 }),
                        json!({ "id": 4, "path": "/Frieren.S01E02.mkv", "bytes": 1_250_000_000u64, "selected": 0 }),
                    ],
                    selected_files: None,
                    links: vec![
                        format!("{base_url}/hoster/ep1"),
                        format!("{base_url}/hoster/ep2"),
                    ],
                    error: None,
                    error_code: None,
                },
            );
            return (
                StatusCode::CREATED,
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        "invalid_payloads" => {
            let magnet = form.get("magnet").map(String::as_str).unwrap_or("");
            let (id, files) = if magnet.contains("11111111") {
                (
                    "RD_MALWARE",
                    vec![
                        json!({ "id": 1, "path": "/Movie.2025.1080p.mkv", "bytes": 1_200_000_000u64, "selected": 0 }),
                        json!({ "id": 2, "path": "/CodecInstaller.exe", "bytes": 450_000, "selected": 0 }),
                    ],
                )
            } else if magnet.contains("22222222") {
                (
                    "RD_ARCHIVE",
                    vec![
                        json!({ "id": 1, "path": "/Sample/sample.mkv", "bytes": 15_000_000, "selected": 0 }),
                        json!({ "id": 2, "path": "/Movie.2025.rar", "bytes": 1_400_000_000u64, "selected": 0 }),
                    ],
                )
            } else if magnet.contains("33333333") {
                (
                    "RD_SAMPLE",
                    vec![
                        json!({ "id": 1, "path": "/release.nfo", "bytes": 800, "selected": 0 }),
                        json!({ "id": 2, "path": "/Movie.2025.trailer.mp4", "bytes": 25_000_000, "selected": 0 }),
                    ],
                )
            } else {
                (
                    "RD_FAKE_PACK",
                    vec![
                        json!({ "id": 1, "path": "/Show.S01E01.1080p.mkv", "bytes": 800_000_000, "selected": 0 }),
                    ],
                )
            };
            guard.torrents.insert(
                id.to_owned(),
                MockRdTorrent {
                    id: id.to_owned(),
                    filename: format!("{id}.release"),
                    status: "waiting_files_selection".to_owned(),
                    progress: 0.0,
                    bytes: 1_000_000,
                    files,
                    selected_files: None,
                    links: vec![],
                    error: None,
                    error_code: None,
                },
            );
            return (
                StatusCode::CREATED,
                Json(json!({ "id": id, "uri": format!("{base_url}/torrents/info/{id}") })),
            );
        }
        _ => {}
    }

    let _magnet = form.get("magnet").cloned().unwrap_or_default();
    let id = "RD_OK_1".to_owned();
    let payload_len = guard.cdn_files.get("frieren.mkv").map_or(0, Vec::len) as u64;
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
    let payload_len = guard.cdn_files.get("frieren.mkv").map_or(0, Vec::len) as u64;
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
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let guard = state.inner.lock().await;
    if !check_bearer(&headers, &guard.expected_token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "bad_token", "error_code": 8 })),
        );
    }
    let link = form.get("link").map(String::as_str).unwrap_or("");
    let (key, fname) = if link.ends_with("/ep1") {
        ("ep1.mkv", "Frieren.S01E01.mkv")
    } else if link.ends_with("/ep2") {
        ("ep2.mkv", "Frieren.S01E02.mkv")
    } else if link.ends_with("/dup_a") {
        ("dup_a.mkv", "Episode.mkv")
    } else if link.ends_with("/dup_b") {
        ("dup_b.mkv", "Episode.mkv")
    } else {
        ("frieren.mkv", "Frieren.S01E01.1080p.WEB-DL.mkv")
    };
    let size = guard.cdn_files.get(key).map_or(0, Vec::len);
    (
        StatusCode::OK,
        Json(json!({
            "id": format!("UN_{key}"),
            "filename": fname,
            "filesize": size,
            "download": format!("{}/cdn/{key}", guard.base_url),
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

async fn rd_cdn_download(
    State(state): State<SharedRdState>,
    AxumPath(key): AxumPath<String>,
) -> (StatusCode, Bytes) {
    let guard = state.inner.lock().await;
    match guard.cdn_files.get(&key) {
        Some(bytes) => (StatusCode::OK, Bytes::from(bytes.clone())),
        None => (StatusCode::NOT_FOUND, Bytes::new()),
    }
}

async fn spawn_mock_rd(
    token: &str,
    add_magnet_mode: &str,
    cdn_files: HashMap<String, Vec<u8>>,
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
            cdn_files,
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
        .route("/cdn/{key}", get(rd_cdn_download))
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
            "/api/v2/torrents/files",
            get(|| async {
                Json(json!([{
                    "index": 0,
                    "name": "Dmca.Movie.2025.1080p.mkv",
                    "size": 1_000_000_000u64,
                    "priority": 1
                }]))
            }),
        )
        .route(
            "/api/v2/torrents/start",
            post(|| async { (StatusCode::OK, "Ok.") }),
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
                    "amount_left": 600,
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
    let (base_url, rd_state) = spawn_mock_rd(
        "rd-secret-token-xyz",
        "ok",
        HashMap::from([("frieren.mkv".to_owned(), payload.clone())]),
    )
    .await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-secret-token-xyz", dir.path())
                .with_base_url(base_url)
                .with_allow_insecure_http_for_tests(true),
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
async fn real_debrid_multi_file_season_pack_downloads_all_selected_links() {
    let dir = TempDir::new().unwrap();
    let ep1_bytes = b"frieren-episode-01-video-bytes".to_vec();
    let ep2_bytes = b"frieren-episode-02-video-bytes-longer".to_vec();

    let (base_url, rd_state) = spawn_mock_rd(
        "rd-pack-token",
        "season_pack",
        HashMap::from([
            ("ep1.mkv".to_owned(), ep1_bytes.clone()),
            ("ep2.mkv".to_owned(), ep2_bytes.clone()),
        ]),
    )
    .await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-pack-token", dir.path())
                .with_base_url(base_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_real_debrid(rd);

    let req = DownloadRequest {
        release_guid: "rel-pack-1".to_owned(),
        title: "Frieren.S01.1080p.WEB-DL".to_owned(),
        magnet_uri: Some("magnet:?xt=urn:btih:1234567890123456789012345678901234567890".to_owned()),
        torrent_url: None,
        info_hash: Some("1234567890123456789012345678901234567890".to_owned()),
        save_dir: Some(dir.path().to_string_lossy().into_owned()),
        sequential: false,
    };

    orch.start_download(StartDownloadSpec::new(
        "dl_rd_pack",
        DownloadProtocol::RealDebrid,
        req,
    ))
    .await
    .unwrap();

    let _ = orch.poll_download("dl_rd_pack").await.unwrap();
    {
        let guard = rd_state.inner.lock().await;
        assert_eq!(
            guard.torrents["RD_PACK_1"].selected_files.as_deref(),
            Some("3,4")
        );
    }

    let _ = orch.poll_download("dl_rd_pack").await.unwrap();
    let done = orch.poll_download("dl_rd_pack").await.unwrap();
    assert_eq!(done.state, OrchestratorState::Completed);
    assert_eq!(
        done.output_path.as_deref(),
        Some(dir.path().to_string_lossy().as_ref())
    );
    assert_eq!(
        tokio::fs::read(dir.path().join("Frieren.S01E01.mkv"))
            .await
            .unwrap(),
        ep1_bytes
    );
    assert_eq!(
        tokio::fs::read(dir.path().join("Frieren.S01E02.mkv"))
            .await
            .unwrap(),
        ep2_bytes
    );
}

#[tokio::test]
async fn real_debrid_multi_file_duplicate_basenames_disambiguates_without_overwriting() {
    let dir = TempDir::new().unwrap();
    let a_bytes = b"disc-1-episode-bytes".to_vec();
    let b_bytes = b"disc-2-episode-bytes-distinct".to_vec();

    let (base_url, _) = spawn_mock_rd(
        "rd-dup-token",
        "duplicate_basenames",
        HashMap::from([
            ("dup_a.mkv".to_owned(), a_bytes.clone()),
            ("dup_b.mkv".to_owned(), b_bytes.clone()),
        ]),
    )
    .await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-dup-token", dir.path())
                .with_base_url(base_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_real_debrid(rd);

    orch.start_download(StartDownloadSpec::new(
        "dl_rd_dup",
        DownloadProtocol::RealDebrid,
        DownloadRequest {
            release_guid: "rel-dup-1".to_owned(),
            title: "Colliding.Basenames".to_owned(),
            magnet_uri: Some(
                "magnet:?xt=urn:btih:5656565656565656565656565656565656565656".to_owned(),
            ),
            torrent_url: None,
            info_hash: Some("5656565656565656565656565656565656565656".to_owned()),
            save_dir: Some(dir.path().to_string_lossy().into_owned()),
            sequential: false,
        },
    ))
    .await
    .unwrap();

    let done = orch.poll_download("dl_rd_dup").await.unwrap();
    assert_eq!(done.state, OrchestratorState::Completed);
    assert_eq!(
        tokio::fs::read(dir.path().join("Episode.mkv"))
            .await
            .unwrap(),
        a_bytes
    );
    assert_eq!(
        tokio::fs::read(dir.path().join("Episode_2.mkv"))
            .await
            .unwrap(),
        b_bytes
    );
}

#[tokio::test]
async fn real_debrid_infringing_automatically_reroutes_to_bittorrent_and_persists() {
    let dir = TempDir::new().unwrap();
    let (rd_url, rd_state) =
        spawn_mock_rd("rd-token-reroute", "infringing_on_info", HashMap::new()).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-reroute", dir.path())
                .with_base_url(rd_url)
                .with_allow_insecure_http_for_tests(true),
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
            .contains(&"RD_DMCA_1".to_owned())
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
async fn real_debrid_virus_fails_as_client_error_and_never_reroutes_to_bittorrent() {
    let dir = TempDir::new().unwrap();
    let (rd_url, _rd_state) =
        spawn_mock_rd("rd-token-virus", "virus_on_info", HashMap::new()).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-virus", dir.path())
                .with_base_url(rd_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let qbit = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(qbit_url, "admin", "pass")).unwrap(),
    );

    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path())
        .with_real_debrid(rd)
        .with_qbittorrent(qbit)
        .with_fallback_protocol(Some(DownloadProtocol::QBittorrent));

    let req = DownloadRequest {
        release_guid: "rel-virus-1".to_owned(),
        title: "Malware.Flagged.Release.mkv".to_owned(),
        magnet_uri: Some("magnet:?xt=urn:btih:ffffffffffffffffffffffffffffffffffffffff".to_owned()),
        torrent_url: None,
        info_hash: Some("ffffffffffffffffffffffffffffffffffffffff".to_owned()),
        save_dir: None,
        sequential: false,
    };

    orch.start_download(StartDownloadSpec::new(
        "dl_virus_1",
        DownloadProtocol::RealDebrid,
        req,
    ))
    .await
    .unwrap();

    let failed = orch.poll_download("dl_virus_1").await.unwrap();
    assert_eq!(failed.state, OrchestratorState::Failed);
    assert_eq!(failed.protocol, DownloadProtocol::RealDebrid);
    assert_eq!(failed.rerouted_from, None);
    assert!(matches!(
        failed.failure_cause,
        Some(DownloadFailureCause::ClientError { .. })
    ));
    assert!(
        qbit_state.added_magnets.lock().await.is_empty(),
        "virus-flagged torrent must NEVER auto-reroute to BitTorrent"
    );
}

#[tokio::test]
async fn real_debrid_magnet_conversion_stalled_never_reroutes_to_bittorrent() {
    let dir = TempDir::new().unwrap();
    let (rd_url, _rd_state) =
        spawn_mock_rd("rd-token-stall", "magnet_conversion", HashMap::new()).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-stall", dir.path())
                .with_base_url(rd_url)
                .with_allow_insecure_http_for_tests(true)
                .with_max_magnet_conversion_polls(3),
        )
        .unwrap(),
    );
    let qbit = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(qbit_url, "admin", "pass")).unwrap(),
    );

    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path())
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
async fn real_debrid_redacts_secrets_and_enforces_https_by_default() {
    let dir = TempDir::new().unwrap();
    let secret = "super-secret-rd-bearer-9999";
    let (rd_url, _rd_state) = spawn_mock_rd("different-valid-token", "ok", HashMap::new()).await;

    let cfg = RealDebridConfig::new(secret, dir.path()).with_base_url(rd_url);
    let cfg_debug = format!("{cfg:?}");
    assert!(!cfg_debug.contains(secret));
    assert!(cfg_debug.contains("[REDACTED]"));

    let client = RealDebridClient::new(cfg).unwrap();
    let client_debug = format!("{client:?}");
    assert!(!client_debug.contains(secret));

    let unrestricted = RdUnrestrictedLink {
        id: "u1".to_owned(),
        filename: "movie.mkv".to_owned(),
        filesize: 100,
        download: "http://cdn.example/secret-download-token-123/movie.mkv".to_owned(),
    };
    let link_dbg = format!("{unrestricted:?}");
    assert!(!link_dbg.contains("secret-download-token-123"));
    assert!(link_dbg.contains("[REDACTED]"));

    let https_err = client
        .download_unrestricted_file(&unrestricted, dir.path(), |_, _| {})
        .await
        .unwrap_err();
    assert!(matches!(
        https_err,
        DownloadFailureCause::ClientError { .. }
    ));
    assert!(https_err.detail().contains("non-HTTPS"));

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

#[tokio::test]
async fn real_debrid_orchestrator_rejects_invalid_payloads_before_select_files_and_never_reroutes()
{
    let dir = TempDir::new().unwrap();
    let (rd_url, rd_state) =
        spawn_mock_rd("rd-token-invalid", "invalid_payloads", HashMap::new()).await;
    let (qbit_url, qbit_state) = spawn_mock_qbit_fallback().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token-invalid", dir.path())
                .with_base_url(rd_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let qbit = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(qbit_url, "admin", "pass")).unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store.clone(), dir.path())
        .with_real_debrid(Arc::clone(&rd))
        .with_qbittorrent(qbit)
        .with_fallback_protocol(Some(DownloadProtocol::QBittorrent));

    assert!(matches!(
        rd.select_files("RD_MALWARE", &[]).await,
        Err(DownloadFailureCause::InvalidPayload { .. })
    ));

    let cases = [
        (
            "dl_rd_malware",
            "1111111111111111111111111111111111111111",
            PayloadExpectation::AnyVideo,
            "RD_MALWARE",
        ),
        (
            "dl_rd_archive",
            "2222222222222222222222222222222222222222",
            PayloadExpectation::AnyVideo,
            "RD_ARCHIVE",
        ),
        (
            "dl_rd_sample",
            "3333333333333333333333333333333333333333",
            PayloadExpectation::AnyVideo,
            "RD_SAMPLE",
        ),
        (
            "dl_rd_fake_pack",
            "4444444444444444444444444444444444444444",
            PayloadExpectation::SeasonPack { min_episodes: 4 },
            "RD_FAKE_PACK",
        ),
    ];

    for (dl_id, hash, expectation, expected_rd_id) in cases {
        let req = DownloadRequest {
            release_guid: format!("guid-{dl_id}"),
            title: dl_id.to_owned(),
            magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash}")),
            torrent_url: None,
            info_hash: Some(hash.to_owned()),
            save_dir: None,
            sequential: false,
        };
        orch.start_download(
            StartDownloadSpec::new(dl_id, DownloadProtocol::RealDebrid, req)
                .with_payload_expectation(expectation),
        )
        .await
        .unwrap();

        let snap = orch.poll_download(dl_id).await.unwrap();
        assert_eq!(snap.state, OrchestratorState::Failed, "case {dl_id}");
        assert_eq!(snap.protocol, DownloadProtocol::RealDebrid, "case {dl_id}");
        assert_eq!(snap.rerouted_from, None, "case {dl_id}");
        assert!(
            matches!(
                snap.failure_cause,
                Some(DownloadFailureCause::InvalidPayload { .. })
            ),
            "case {dl_id} got {:?}",
            snap.failure_cause
        );

        let cp = store
            .get_download_checkpoint(dl_id)
            .await
            .unwrap()
            .expect("checkpoint saved");
        assert_eq!(cp.orchestrator_state.as_deref(), Some("failed"));
        assert!(
            rd_state
                .inner
                .lock()
                .await
                .deleted_ids
                .contains(&expected_rd_id.to_owned()),
            "rejected RD torrent {expected_rd_id} must be deleted on RD"
        );
    }

    assert_eq!(
        rd_state.select_files_calls.load(Ordering::SeqCst),
        0,
        "selectFiles must never be called for rejected payloads"
    );
    assert!(
        qbit_state.added_magnets.lock().await.is_empty(),
        "InvalidPayload must never reroute from Real-Debrid to BitTorrent"
    );
}
