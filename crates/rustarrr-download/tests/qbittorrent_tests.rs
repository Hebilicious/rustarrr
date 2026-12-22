use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustarrr_domain::{
    DownloadClient, DownloadItem, DownloadProtocol, DownloadRequest, DownloadState, ExtensionError,
};
use rustarrr_download::{
    DownloadFailureCause, DownloadOrchestrator, OrchestratorState, PayloadExpectation,
    QBitSeedingOutcome, QBittorrentClient, QBittorrentConfig, SeedingPolicy, StartDownloadSpec,
};
use rustarrr_store::{DownloadCheckpoint, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

#[derive(Clone)]
enum MockFilesBehavior {
    Immediate(Vec<Value>),
    AfterPolls {
        return_404_first: bool,
        empty_polls: usize,
        files: Vec<Value>,
    },
    NeverResolve,
}

fn bencode_bytes(buf: &mut Vec<u8>, s: &str) {
    buf.extend_from_slice(s.len().to_string().as_bytes());
    buf.push(b':');
    buf.extend_from_slice(s.as_bytes());
}

fn build_single_file_torrent(name: &str, size: u64) -> (Vec<u8>, String) {
    let piece_len = size.max(16_384);
    let mut out = Vec::new();
    out.extend_from_slice(b"d8:announce10:http://loc4:infod6:lengthi");
    out.extend_from_slice(size.to_string().as_bytes());
    out.extend_from_slice(b"e4:name");
    bencode_bytes(&mut out, name);
    out.extend_from_slice(b"12:piece lengthi");
    out.extend_from_slice(piece_len.to_string().as_bytes());
    out.extend_from_slice(b"e6:pieces20:");
    out.extend_from_slice(&[0u8; 20]);
    out.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&out)
        .expect("valid single-file torrent")
        .info_hash
        .as_string();
    (out, hash)
}

fn build_multi_file_torrent(root: &str, files: &[(&[&str], u64)]) -> (Vec<u8>, String) {
    let total: u64 = files.iter().map(|(_, sz)| *sz).sum();
    let piece_len = total.max(16_384);
    let mut out = Vec::new();
    out.extend_from_slice(b"d8:announce10:http://loc4:infod5:filesl");
    for (segments, sz) in files {
        out.extend_from_slice(b"d6:lengthi");
        out.extend_from_slice(sz.to_string().as_bytes());
        out.extend_from_slice(b"e4:pathl");
        for seg in *segments {
            bencode_bytes(&mut out, seg);
        }
        out.extend_from_slice(b"ee");
    }
    out.extend_from_slice(b"e4:name");
    bencode_bytes(&mut out, root);
    out.extend_from_slice(b"12:piece lengthi");
    out.extend_from_slice(piece_len.to_string().as_bytes());
    out.extend_from_slice(b"e6:pieces20:");
    out.extend_from_slice(&[0u8; 20]);
    out.extend_from_slice(b"ee");
    let hash = librqbit::torrent_from_bytes(&out)
        .expect("valid multi-file torrent")
        .info_hash
        .as_string();
    (out, hash)
}

struct MockQbitTorrent {
    hash: String,
    name: String,
    state: String,
    progress: f64,
    size: u64,
    amount_left: u64,
    uploaded: u64,
    seeding_time: u64,
    content_path: String,
}

struct MockQbitInner {
    valid_user: String,
    valid_pass: String,
    active_sid: String,
    session_counter: usize,
    use_v4_resume: bool,
    fail_start_500: bool,
    fail_delete_500: bool,
    torrents: HashMap<String, MockQbitTorrent>,
    files_by_hash: HashMap<String, MockFilesBehavior>,
    files_poll_counts: HashMap<String, usize>,
    added_magnets: Vec<String>,
    added_torrent_bytes: Vec<(String, usize)>,
    add_flags: Vec<(Option<String>, Option<String>)>,
    last_ratio_limit: Option<String>,
    last_seeding_time_limit: Option<String>,
    last_sequential: Option<String>,
    file_prio_requests: Vec<(String, String, String)>,
    started_hashes: Vec<String>,
    resumed_hashes: Vec<String>,
    stopped_hashes: Vec<String>,
    deleted_requests: Vec<(String, bool)>,
    action_log: Vec<String>,
}

#[derive(Clone)]
struct SharedQbit {
    inner: Arc<Mutex<MockQbitInner>>,
    login_calls: Arc<AtomicUsize>,
}

fn has_valid_sid(headers: &HeaderMap, active_sid: &str) -> bool {
    headers
        .get("cookie")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|cookie| cookie.contains(&format!("SID={active_sid}")))
}

async fn qbit_login(
    State(state): State<SharedQbit>,
    Form(form): Form<HashMap<String, String>>,
) -> (StatusCode, HeaderMap, &'static str) {
    let n = state.login_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let mut guard = state.inner.lock().await;
    let user = form.get("username").map(String::as_str).unwrap_or("");
    let pass = form.get("password").map(String::as_str).unwrap_or("");
    if user != guard.valid_user || pass != guard.valid_pass {
        return (StatusCode::OK, HeaderMap::new(), "Fails.");
    }
    guard.session_counter = n;
    let sid = format!("secret-sid-token-{n}");
    guard.active_sid = sid.clone();
    let mut headers = HeaderMap::new();
    headers.insert(
        "set-cookie",
        format!("SID={sid}; HttpOnly; Path=/").parse().unwrap(),
    );
    (StatusCode::OK, headers, "Ok.")
}

async fn qbit_add(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> (StatusCode, &'static str) {
    {
        let guard = state.inner.lock().await;
        if !has_valid_sid(&headers, &guard.active_sid) {
            return (StatusCode::FORBIDDEN, "Forbidden");
        }
    }

    let mut urls: Option<String> = None;
    let mut torrent_file: Option<(String, Vec<u8>)> = None;
    let mut ratio_limit: Option<String> = None;
    let mut seeding_time_limit: Option<String> = None;
    let mut sequential: Option<String> = None;
    let mut paused: Option<String> = None;
    let mut stopped: Option<String> = None;

    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or("").to_owned();
        match name.as_str() {
            "urls" => urls = field.text().await.ok(),
            "torrents" => {
                let fname = field.file_name().unwrap_or("upload.torrent").to_owned();
                if let Ok(bytes) = field.bytes().await {
                    torrent_file = Some((fname, bytes.to_vec()));
                }
            }
            "ratioLimit" => ratio_limit = field.text().await.ok(),
            "seedingTimeLimit" => seeding_time_limit = field.text().await.ok(),
            "sequentialDownload" => sequential = field.text().await.ok(),
            "paused" => paused = field.text().await.ok(),
            "stopped" => stopped = field.text().await.ok(),
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let is_paused = paused.as_deref() == Some("true") || stopped.as_deref() == Some("true");
    let mut guard = state.inner.lock().await;
    guard.last_ratio_limit = ratio_limit;
    guard.last_seeding_time_limit = seeding_time_limit;
    guard.last_sequential = sequential;
    guard.add_flags.push((paused, stopped));

    if let Some(magnet) = urls {
        let hash = rustarrr_download::http::extract_infohash_from_magnet(&magnet)
            .unwrap_or_else(|| "1111111111111111111111111111111111111111".to_owned());
        guard.added_magnets.push(magnet);
        guard.files_by_hash.entry(hash.clone()).or_insert_with(|| {
            MockFilesBehavior::Immediate(vec![json!({
                "index": 0,
                "name": "Magnet.Movie.1080p.mkv",
                "size": 2_000,
                "priority": 1
            })])
        });
        guard.torrents.insert(
            hash.clone(),
            MockQbitTorrent {
                hash,
                name: "Magnet.Movie.1080p.mkv".to_owned(),
                state: if is_paused {
                    "pausedDL".to_owned()
                } else {
                    "downloading".to_owned()
                },
                progress: 0.5,
                size: 2_000,
                amount_left: 1_000,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Magnet.Movie.1080p.mkv".to_owned(),
            },
        );
    }

    if let Some((fname, bytes)) = torrent_file {
        let hash = librqbit::torrent_from_bytes(&bytes)
            .map(|t| t.info_hash.as_string())
            .unwrap_or_else(|_| "2222222222222222222222222222222222222222".to_owned());
        guard.added_torrent_bytes.push((fname, bytes.len()));
        guard.torrents.insert(
            hash.clone(),
            MockQbitTorrent {
                hash,
                name: "Bytes.Episode.S01E01.mkv".to_owned(),
                state: if is_paused {
                    "pausedDL".to_owned()
                } else {
                    "uploading".to_owned()
                },
                progress: 1.0,
                size: 1_000,
                amount_left: 0,
                uploaded: 200,
                seeding_time: 10,
                content_path: "/downloads/Bytes.Episode.S01E01.mkv".to_owned(),
            },
        );
    }

    (StatusCode::OK, "Ok.")
}

async fn qbit_files(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return (StatusCode::FORBIDDEN, Json(json!("Forbidden")));
    }
    let Some(hash) = params.get("hash").cloned() else {
        return (StatusCode::BAD_REQUEST, Json(json!("missing hash")));
    };
    let count = guard.files_poll_counts.entry(hash.clone()).or_insert(0);
    *count += 1;
    let poll_num = *count;

    match guard.files_by_hash.get(&hash).cloned() {
        None => (StatusCode::NOT_FOUND, Json(json!("Not Found"))),
        Some(MockFilesBehavior::Immediate(files)) => (StatusCode::OK, Json(Value::Array(files))),
        Some(MockFilesBehavior::AfterPolls {
            return_404_first,
            empty_polls,
            files,
        }) => {
            if return_404_first && poll_num == 1 {
                return (StatusCode::NOT_FOUND, Json(json!("Not Found")));
            }
            let offset = usize::from(return_404_first);
            if poll_num <= offset + empty_polls {
                return (StatusCode::OK, Json(Value::Array(Vec::new())));
            }
            (StatusCode::OK, Json(Value::Array(files)))
        }
        Some(MockFilesBehavior::NeverResolve) => (StatusCode::OK, Json(Value::Array(Vec::new()))),
    }
}

async fn qbit_file_prio(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return StatusCode::FORBIDDEN;
    }
    let hash = form.get("hash").cloned().unwrap_or_default();
    let id = form.get("id").cloned().unwrap_or_default();
    let priority = form.get("priority").cloned().unwrap_or_default();
    guard
        .action_log
        .push(format!("filePrio:{hash}:{id}:{priority}"));
    guard.file_prio_requests.push((hash, id, priority));
    StatusCode::OK
}

async fn qbit_start(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return StatusCode::FORBIDDEN;
    }
    if guard.fail_start_500 {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    if guard.use_v4_resume {
        return StatusCode::NOT_FOUND;
    }
    if let Some(hashes) = form.get("hashes").cloned() {
        guard.action_log.push(format!("start:{hashes}"));
        guard.started_hashes.push(hashes.clone());
        if let Some(t) = guard.torrents.get_mut(&hashes) {
            t.state = "downloading".to_owned();
        }
    }
    StatusCode::OK
}

async fn qbit_resume(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return StatusCode::FORBIDDEN;
    }
    if let Some(hashes) = form.get("hashes").cloned() {
        guard.action_log.push(format!("resume:{hashes}"));
        guard.resumed_hashes.push(hashes.clone());
        if let Some(t) = guard.torrents.get_mut(&hashes) {
            t.state = "downloading".to_owned();
        }
    }
    StatusCode::OK
}

async fn qbit_info(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    let guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return (StatusCode::FORBIDDEN, Json(json!("Forbidden")));
    }

    let filter = params.get("hashes").cloned();
    let list: Vec<Value> = guard
        .torrents
        .values()
        .filter(|t| filter.as_deref().is_none_or(|h| h == t.hash))
        .map(|t| {
            json!({
                "hash": t.hash,
                "name": t.name,
                "state": t.state,
                "progress": t.progress,
                "size": t.size,
                "total_size": t.size,
                "downloaded": (t.size as f64 * t.progress) as u64,
                "completed": (t.size as f64 * t.progress) as u64,
                "amount_left": t.amount_left,
                "uploaded": t.uploaded,
                "ratio": if t.size > 0 { t.uploaded as f64 / t.size as f64 } else { 0.0 },
                "seeding_time": t.seeding_time,
                "content_path": t.content_path,
            })
        })
        .collect();

    (StatusCode::OK, Json(Value::Array(list)))
}

async fn qbit_stop(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return StatusCode::FORBIDDEN;
    }
    if let Some(hashes) = form.get("hashes") {
        guard.stopped_hashes.push(hashes.clone());
    }
    StatusCode::OK
}

async fn qbit_delete(
    State(state): State<SharedQbit>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> StatusCode {
    let mut guard = state.inner.lock().await;
    if !has_valid_sid(&headers, &guard.active_sid) {
        return StatusCode::FORBIDDEN;
    }
    if guard.fail_delete_500 {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    if let Some(hashes) = form.get("hashes") {
        let delete_files = form.get("deleteFiles").is_some_and(|v| v == "true");
        guard
            .action_log
            .push(format!("delete:{hashes}:{delete_files}"));
        guard.deleted_requests.push((hashes.clone(), delete_files));
        guard.torrents.remove(hashes);
    }
    StatusCode::OK
}

async fn spawn_mock_qbit(user: &str, pass: &str) -> (String, SharedQbit) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let state = SharedQbit {
        inner: Arc::new(Mutex::new(MockQbitInner {
            valid_user: user.to_owned(),
            valid_pass: pass.to_owned(),
            active_sid: String::new(),
            session_counter: 0,
            use_v4_resume: false,
            fail_start_500: false,
            fail_delete_500: false,
            torrents: HashMap::new(),
            files_by_hash: HashMap::new(),
            files_poll_counts: HashMap::new(),
            added_magnets: Vec::new(),
            added_torrent_bytes: Vec::new(),
            add_flags: Vec::new(),
            last_ratio_limit: None,
            last_seeding_time_limit: None,
            last_sequential: None,
            file_prio_requests: Vec::new(),
            started_hashes: Vec::new(),
            resumed_hashes: Vec::new(),
            stopped_hashes: Vec::new(),
            deleted_requests: Vec::new(),
            action_log: Vec::new(),
        })),
        login_calls: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route("/api/v2/auth/login", post(qbit_login))
        .route("/api/v2/torrents/add", post(qbit_add))
        .route("/api/v2/torrents/files", get(qbit_files))
        .route("/api/v2/torrents/filePrio", post(qbit_file_prio))
        .route("/api/v2/torrents/start", post(qbit_start))
        .route("/api/v2/torrents/resume", post(qbit_resume))
        .route("/api/v2/torrents/info", get(qbit_info))
        .route("/api/v2/torrents/stop", post(qbit_stop))
        .route("/api/v2/torrents/delete", post(qbit_delete))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{addr}"), state)
}

#[tokio::test]
async fn qbittorrent_login_add_magnet_and_bytes_poll_and_seeding_policies() {
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let client = QBittorrentClient::new(
        QBittorrentConfig::new(base_url, "qbit_admin", "qbit_secret_pw")
            .with_category("rustarrr")
            .with_seeding_policy(SeedingPolicy::MoveAndRemoveAtZero),
    )
    .unwrap();

    let item = client
        .submit(&DownloadRequest {
            release_guid: "g-mag".to_owned(),
            title: "Magnet.Movie.1080p.mkv".to_owned(),
            magnet_uri: Some(
                "magnet:?xt=urn:btih:1111111111111111111111111111111111111111".to_owned(),
            ),
            torrent_url: None,
            info_hash: Some("1111111111111111111111111111111111111111".to_owned()),
            save_dir: Some("/downloads".to_owned()),
            sequential: true,
        })
        .await
        .unwrap();

    assert_eq!(item.protocol, DownloadProtocol::QBittorrent);
    assert_eq!(item.state, DownloadState::Downloading);
    assert_eq!(item.progress_bps, 5000);
    assert_eq!(mock.login_calls.load(Ordering::SeqCst), 1);

    {
        let guard = mock.inner.lock().await;
        assert_eq!(guard.last_ratio_limit.as_deref(), Some("0"));
        assert_eq!(guard.last_sequential.as_deref(), Some("true"));
    }

    let (valid_bytes, hash_bytes) = build_single_file_torrent("Bytes.Episode.S01E01.mkv", 1_000);
    client
        .add_torrent_bytes(
            "Bytes.Episode.S01E01",
            valid_bytes,
            Some("/downloads"),
            false,
        )
        .await
        .unwrap();

    let listed = client.list().await.unwrap();
    assert_eq!(listed.len(), 2);

    let seed_check = client
        .enforce_seeding_policy(
            &hash_bytes,
            SeedingPolicy::hardlink_and_seed(1.0, Some(3600)),
        )
        .await
        .unwrap();
    assert_eq!(
        seed_check,
        QBitSeedingOutcome::StillSeeding {
            uploaded_bytes: 200
        }
    );

    let ratio_zero = client
        .enforce_seeding_policy(&hash_bytes, SeedingPolicy::MoveAndRemoveAtZero)
        .await
        .unwrap();
    assert_eq!(
        ratio_zero,
        QBitSeedingOutcome::RemovedAfterPolicy {
            output_path: Some("/downloads/Bytes.Episode.S01E01.mkv".to_owned())
        }
    );
    {
        let guard = mock.inner.lock().await;
        assert!(guard.stopped_hashes.contains(&hash_bytes));
        assert!(guard.deleted_requests.contains(&(hash_bytes, false)));
    }
}

#[tokio::test]
async fn qbittorrent_99_99_percent_downloading_is_not_treated_as_completed_or_removed() {
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let hash = "3333333333333333333333333333333333333333".to_owned();
    mock.inner.lock().await.torrents.insert(
        hash.clone(),
        MockQbitTorrent {
            hash: hash.clone(),
            name: "AlmostDone.Movie.2160p.mkv".to_owned(),
            state: "downloading".to_owned(),
            progress: 0.9999,
            size: 10_000_000,
            amount_left: 1_024,
            uploaded: 0,
            seeding_time: 0,
            content_path: "/downloads/AlmostDone.Movie.2160p.mkv".to_owned(),
        },
    );

    let client = QBittorrentClient::new(QBittorrentConfig::new(
        base_url,
        "qbit_admin",
        "qbit_secret_pw",
    ))
    .unwrap();

    let list = client.list().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].state, DownloadState::Downloading);

    let outcome = client
        .enforce_seeding_policy(&hash, SeedingPolicy::MoveAndRemoveAtZero)
        .await
        .unwrap();
    assert_eq!(outcome, QBitSeedingOutcome::InProgress);

    let guard = mock.inner.lock().await;
    assert!(guard.stopped_hashes.is_empty());
    assert!(guard.deleted_requests.is_empty());
}

#[tokio::test]
async fn qbittorrent_single_flight_403_reauth_logs_in_only_once() {
    let (base_url, mock) = spawn_mock_qbit("qbit_user", "qbit_pw").await;
    let client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(base_url, "qbit_user", "qbit_pw")).unwrap(),
    );

    let _ = client.list().await.unwrap();
    assert_eq!(mock.login_calls.load(Ordering::SeqCst), 1);

    mock.inner.lock().await.active_sid = "expired-server-rotated-sid".to_owned();

    let mut handles = Vec::new();
    for _ in 0..8 {
        let c = Arc::clone(&client);
        handles.push(tokio::spawn(async move { c.list().await }));
    }

    for handle in handles {
        let res = handle.await.unwrap();
        assert!(
            res.is_ok(),
            "concurrent call after 403 re-auth must succeed"
        );
    }

    assert_eq!(mock.login_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn qbittorrent_redacts_secrets_and_rejects_embedded_credential_urls() {
    let user = "secret_qbit_user_77";
    let pass = "secret_qbit_pass_88";
    let cfg = QBittorrentConfig::new("http://127.0.0.1:8080", user, pass);

    let cfg_dbg = format!("{cfg:?}");
    assert!(!cfg_dbg.contains(user));
    assert!(!cfg_dbg.contains(pass));
    assert!(cfg_dbg.contains("[REDACTED]"));

    let client = QBittorrentClient::new(cfg).unwrap();
    let client_dbg = format!("{client:?}");
    assert!(!client_dbg.contains(user));
    assert!(!client_dbg.contains(pass));

    let bad_cfg = QBittorrentConfig::new("http://admin:secret@127.0.0.1:8080", user, pass);
    assert!(QBittorrentClient::new(bad_cfg).is_err());

    let bad_scheme = QBittorrentConfig::new("ftp://127.0.0.1:8080", user, pass);
    assert!(QBittorrentClient::new(bad_scheme).is_err());
}

#[tokio::test]
async fn qbittorrent_submit_with_policy_overrides_client_default_on_all_sources() {
    let dir = tempfile::TempDir::new().unwrap();
    let torrent_path = dir.path().join("valid.torrent");
    let (valid_torrent, _) = build_single_file_torrent("TorrentUrl.Release.mkv", 1_048_576);
    tokio::fs::write(&torrent_path, valid_torrent)
        .await
        .unwrap();

    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let client = QBittorrentClient::new(
        QBittorrentConfig::new(base_url, "qbit_admin", "qbit_secret_pw")
            .with_seeding_policy(SeedingPolicy::MoveAndRemoveAtZero),
    )
    .unwrap();

    let job_policy = SeedingPolicy::hardlink_and_seed(1.5, Some(3600));

    client
        .submit_with_policy(
            &DownloadRequest {
                release_guid: "p-magnet".to_owned(),
                title: "Magnet.Release".to_owned(),
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:1111111111111111111111111111111111111111".to_owned(),
                ),
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
            job_policy,
        )
        .await
        .unwrap();
    {
        let guard = mock.inner.lock().await;
        assert_eq!(guard.last_ratio_limit.as_deref(), Some("1.5000"));
        assert_eq!(guard.last_seeding_time_limit.as_deref(), Some("60"));
    }

    client
        .submit_with_policy(
            &DownloadRequest {
                release_guid: "p-url".to_owned(),
                title: "TorrentUrl.Release".to_owned(),
                magnet_uri: None,
                torrent_url: Some(format!("file://{}", torrent_path.display())),
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
            job_policy,
        )
        .await
        .unwrap();
    {
        let guard = mock.inner.lock().await;
        assert_eq!(guard.last_ratio_limit.as_deref(), Some("1.5000"));
        assert_eq!(guard.last_seeding_time_limit.as_deref(), Some("60"));
    }

    client
        .submit_with_policy(
            &DownloadRequest {
                release_guid: "p-hash".to_owned(),
                title: "HashOnly.Release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: Some("1111111111111111111111111111111111111111".to_owned()),
                save_dir: None,
                sequential: false,
            },
            job_policy,
        )
        .await
        .unwrap();
    {
        let guard = mock.inner.lock().await;
        assert_eq!(guard.last_ratio_limit.as_deref(), Some("1.5000"));
        assert_eq!(guard.last_seeding_time_limit.as_deref(), Some("60"));
    }
}

#[tokio::test]
async fn qbittorrent_rejects_invalid_torrent_bytes_and_urls_before_torrents_add() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(
            base_url,
            "qbit_admin",
            "qbit_secret_pw",
        ))
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch =
        DownloadOrchestrator::new(store.clone(), dir.path()).with_qbittorrent(Arc::clone(&client));

    let (malware_bytes, _) = build_single_file_torrent("Movie.2025.1080p.mkv.exe", 512_000);
    let (archive_bytes, _) = build_single_file_torrent("Show.S01.zip", 1_048_576);
    let (sample_only_bytes, _) = build_multi_file_torrent(
        "SampleRelease",
        &[
            (&["Sample", "Movie.sample.mkv"], 2_000_000),
            (&["release.nfo"], 1_024),
        ],
    );
    let (single_ep_bytes, _) = build_single_file_torrent("FakePack.S01E01.mkv", 500_000_000);

    let url_malware_path = dir.path().join("malware.torrent");
    tokio::fs::write(&url_malware_path, &malware_bytes)
        .await
        .unwrap();

    let direct_err = client
        .add_torrent_bytes("malware", malware_bytes.clone(), None, false)
        .await
        .unwrap_err();
    assert!(
        matches!(direct_err, ExtensionError::InvalidInput { ref message } if message.contains("invalid payload")),
        "expected InvalidInput payload error, got {direct_err:?}"
    );

    let rejected_specs = vec![
        StartDownloadSpec::new(
            "dl_qb_mal_bytes",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-mal".to_owned(),
                title: "Malware.Release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(malware_bytes),
        StartDownloadSpec::new(
            "dl_qb_archive_bytes",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-arc".to_owned(),
                title: "Archive.Release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(archive_bytes),
        StartDownloadSpec::new(
            "dl_qb_sample_bytes",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-smp".to_owned(),
                title: "SampleOnly.Release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(sample_only_bytes),
        StartDownloadSpec::new(
            "dl_qb_fake_pack_bytes",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-pack".to_owned(),
                title: "FakePack.S01".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(single_ep_bytes)
        .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 3 }),
        StartDownloadSpec::new(
            "dl_qb_malformed_bytes",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-bad".to_owned(),
                title: "Malformed.Torrent".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(b"not-valid-bencode".to_vec()),
        StartDownloadSpec::new(
            "dl_qb_mal_url",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-url".to_owned(),
                title: "Malware.Url".to_owned(),
                magnet_uri: None,
                torrent_url: Some(format!("file://{}", url_malware_path.display())),
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        ),
    ];

    for spec in rejected_specs {
        let dl_id = spec.download_id.clone();
        let snap = orch.start_download(spec).await.unwrap();
        assert_eq!(snap.state, OrchestratorState::Failed, "case {dl_id}");
        assert!(
            matches!(
                snap.failure_cause,
                Some(DownloadFailureCause::InvalidPayload { .. })
            ),
            "case {dl_id} got {:?}",
            snap.failure_cause
        );
        let polled = orch.poll_download(&dl_id).await.unwrap();
        assert_eq!(polled.state, OrchestratorState::Failed, "terminal {dl_id}");
    }

    {
        let guard = mock.inner.lock().await;
        assert!(
            guard.added_torrent_bytes.is_empty(),
            "torrents/add must never be called for invalid .torrent payloads"
        );
        assert!(guard.added_magnets.is_empty());
        assert_eq!(mock.login_calls.load(Ordering::SeqCst), 0);
    }

    let (valid_pack_bytes, valid_pack_hash) = build_multi_file_torrent(
        "ValidPack",
        &[
            (&["Show.S01E01.mkv"], 400_000_000),
            (&["Show.S01E02.mkv"], 420_000_000),
            (&["Sample", "sample.mkv"], 12_000_000),
            (&["release.nfo"], 2_048),
        ],
    );
    let valid_snap = orch
        .start_download(
            StartDownloadSpec::new(
                "dl_qb_valid_pack_bytes",
                DownloadProtocol::QBittorrent,
                DownloadRequest {
                    release_guid: "g-valid-pack".to_owned(),
                    title: "ValidPack".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: Some(valid_pack_hash.clone()),
                    save_dir: None,
                    sequential: false,
                },
            )
            .with_torrent_bytes(valid_pack_bytes)
            .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 2 }),
        )
        .await
        .unwrap();
    assert_eq!(valid_snap.state, OrchestratorState::Active);
    assert_eq!(
        valid_snap.external_id.as_deref(),
        Some(valid_pack_hash.as_str())
    );

    let guard = mock.inner.lock().await;
    assert_eq!(guard.added_torrent_bytes.len(), 1);
    assert_eq!(
        guard.add_flags.last(),
        Some(&(Some("true".to_owned()), Some("true".to_owned())))
    );
    assert_eq!(
        guard.action_log,
        vec![
            format!("filePrio:{valid_pack_hash}:2|3:0"),
            format!("start:{valid_pack_hash}"),
        ]
    );
}

#[tokio::test]
async fn qbittorrent_paused_magnet_valid_multi_file_deselects_samples_and_resumes_v5_and_v4() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;

    let hash_v5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
    let hash_v4 = "bdef7bdef7bdef7bdef7bdef7bdef7bdef7bdef7".to_owned();
    let hash_v4_base32 = "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX";

    {
        let mut guard = mock.inner.lock().await;
        guard.files_by_hash.insert(
            hash_v5.clone(),
            MockFilesBehavior::AfterPolls {
                return_404_first: true,
                empty_polls: 2,
                files: vec![
                    json!({ "index": 0, "name": "Show/Show.S01E01.mkv", "size": 500_000_000u64, "priority": 1 }),
                    json!({ "index": 1, "name": "Show/Show.S01E02.mkv", "size": 520_000_000u64, "priority": 1 }),
                    json!({ "index": 2, "name": "Show/Sample/Show.S01E01.sample.mkv", "size": 15_000_000u64, "priority": 1 }),
                    json!({ "index": 3, "name": "Show/info.nfo", "size": 1_024u64, "priority": 1 }),
                ],
            },
        );
        guard.files_by_hash.insert(
            hash_v4.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Movie.2025/Movie.2025.1080p.mkv", "size": 2_000_000_000u64, "priority": 1 }),
                json!({ "index": 1, "name": "Movie.2025/RARBG.com.mp4", "size": 2_000_000u64, "priority": 1 }),
            ]),
        );
    }

    let client = Arc::new(
        QBittorrentClient::new(
            QBittorrentConfig::new(base_url, "qbit_admin", "qbit_secret_pw")
                .with_magnet_metadata_timeout(Duration::from_secs(5)),
        )
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_qbittorrent(Arc::clone(&client));

    let v5_snap = orch
        .start_download(
            StartDownloadSpec::new(
                "dl_qb_mag_v5",
                DownloadProtocol::QBittorrent,
                DownloadRequest {
                    release_guid: "g-v5".to_owned(),
                    title: "Show.S01".to_owned(),
                    magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash_v5}")),
                    torrent_url: None,
                    info_hash: None,
                    save_dir: None,
                    sequential: false,
                },
            )
            .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 2 }),
        )
        .await
        .unwrap();
    assert_eq!(v5_snap.state, OrchestratorState::Active);
    assert_eq!(v5_snap.external_id.as_deref(), Some(hash_v5.as_str()));

    mock.inner.lock().await.use_v4_resume = true;

    let v4_snap = orch
        .start_download(
            StartDownloadSpec::new(
                "dl_qb_mag_v4",
                DownloadProtocol::QBittorrent,
                DownloadRequest {
                    release_guid: "g-v4".to_owned(),
                    title: "Movie.2025".to_owned(),
                    magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash_v4_base32}")),
                    torrent_url: None,
                    info_hash: None,
                    save_dir: None,
                    sequential: false,
                },
            )
            .with_payload_expectation(PayloadExpectation::SingleMedia),
        )
        .await
        .unwrap();
    assert_eq!(v4_snap.state, OrchestratorState::Active);
    assert_eq!(v4_snap.external_id.as_deref(), Some(hash_v4.as_str()));

    let guard = mock.inner.lock().await;
    assert_eq!(
        guard.add_flags,
        vec![
            (Some("true".to_owned()), Some("true".to_owned())),
            (Some("true".to_owned()), Some("true".to_owned())),
        ]
    );
    assert_eq!(
        guard.action_log,
        vec![
            format!("filePrio:{hash_v5}:2|3:0"),
            format!("start:{hash_v5}"),
            format!("filePrio:{hash_v4}:1:0"),
            format!("resume:{hash_v4}"),
        ]
    );
    assert!(guard.deleted_requests.is_empty());
}

#[tokio::test]
async fn qbittorrent_paused_magnet_rejects_invalid_payloads_deletes_remote_and_fails_terminally() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;

    let cases = [
        (
            "dl_qb_mag_malware",
            "1111111111111111111111111111111111111111",
            PayloadExpectation::AnyVideo,
            vec![
                json!({ "index": 0, "name": "Movie.2025.1080p.mkv", "size": 1_500_000_000u64, "priority": 1 }),
                json!({ "index": 1, "name": "Codec_Installer.exe", "size": 250_000u64, "priority": 1 }),
            ],
        ),
        (
            "dl_qb_mag_archive",
            "2222222222222222222222222222222222222222",
            PayloadExpectation::AnyVideo,
            vec![
                json!({ "index": 0, "name": "Movie.2025.part1.rar", "size": 700_000_000u64, "priority": 1 }),
                json!({ "index": 1, "name": "Movie.2025.r00", "size": 700_000_000u64, "priority": 1 }),
            ],
        ),
        (
            "dl_qb_mag_sample_only",
            "3333333333333333333333333333333333333333",
            PayloadExpectation::AnyVideo,
            vec![
                json!({ "index": 0, "name": "Sample/Movie.2025.sample.mkv", "size": 20_000_000u64, "priority": 1 }),
                json!({ "index": 1, "name": "release.nfo", "size": 1_024u64, "priority": 1 }),
            ],
        ),
        (
            "dl_qb_mag_fake_pack",
            "4444444444444444444444444444444444444444",
            PayloadExpectation::SeasonPack { min_episodes: 3 },
            vec![
                json!({ "index": 0, "name": "Show.S01E01.1080p.mkv", "size": 800_000_000u64, "priority": 1 }),
            ],
        ),
    ];

    {
        let mut guard = mock.inner.lock().await;
        for (_, hash, _, files) in &cases {
            guard.files_by_hash.insert(
                (*hash).to_owned(),
                MockFilesBehavior::Immediate(files.clone()),
            );
        }
    }

    let client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(
            base_url,
            "qbit_admin",
            "qbit_secret_pw",
        ))
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch =
        DownloadOrchestrator::new(store.clone(), dir.path()).with_qbittorrent(Arc::clone(&client));

    for (dl_id, hash, expectation, _) in &cases {
        let snap = orch
            .start_download(
                StartDownloadSpec::new(
                    *dl_id,
                    DownloadProtocol::QBittorrent,
                    DownloadRequest {
                        release_guid: format!("guid-{dl_id}"),
                        title: (*dl_id).to_owned(),
                        magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash}")),
                        torrent_url: None,
                        info_hash: Some((*hash).to_owned()),
                        save_dir: None,
                        sequential: false,
                    },
                )
                .with_payload_expectation(*expectation),
            )
            .await
            .unwrap();

        assert_eq!(snap.state, OrchestratorState::Failed, "case {dl_id}");
        assert_eq!(snap.protocol, DownloadProtocol::QBittorrent);
        assert_eq!(snap.rerouted_from, None);
        assert!(
            matches!(
                snap.failure_cause,
                Some(DownloadFailureCause::InvalidPayload { .. })
            ),
            "case {dl_id} got {:?}",
            snap.failure_cause
        );

        let polled = orch.poll_download(dl_id).await.unwrap();
        assert_eq!(polled.state, OrchestratorState::Failed);
    }

    let guard = mock.inner.lock().await;
    assert!(guard.started_hashes.is_empty());
    assert!(guard.resumed_hashes.is_empty());
    assert!(guard.file_prio_requests.is_empty());
    assert!(guard.torrents.is_empty());
    for (_, hash, _, _) in &cases {
        assert!(
            guard.deleted_requests.contains(&((*hash).to_owned(), true)),
            "rejected magnet {hash} must be deleted with deleteFiles=true"
        );
    }
}

#[tokio::test]
async fn qbittorrent_paused_magnet_metadata_timeout_cleans_up_remote_torrent() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let hash = "5555555555555555555555555555555555555555".to_owned();
    mock.inner
        .lock()
        .await
        .files_by_hash
        .insert(hash.clone(), MockFilesBehavior::NeverResolve);

    let client = Arc::new(
        QBittorrentClient::new(
            QBittorrentConfig::new(base_url, "qbit_admin", "qbit_secret_pw")
                .with_magnet_metadata_timeout(Duration::from_millis(120)),
        )
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_qbittorrent(Arc::clone(&client));

    let snap = orch
        .start_download(StartDownloadSpec::new(
            "dl_qb_mag_timeout",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-timeout".to_owned(),
                title: "Stalled.Magnet".to_owned(),
                magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash}")),
                torrent_url: None,
                info_hash: Some(hash.clone()),
                save_dir: None,
                sequential: false,
            },
        ))
        .await
        .unwrap();

    assert_eq!(snap.state, OrchestratorState::Failed);
    assert!(
        matches!(
            snap.failure_cause,
            Some(DownloadFailureCause::ClientError { ref detail }) if detail.contains("timed out")
        ),
        "expected timeout ClientError, got {:?}",
        snap.failure_cause
    );

    let guard = mock.inner.lock().await;
    assert_eq!(
        guard.add_flags,
        vec![(Some("true".to_owned()), Some("true".to_owned()))]
    );
    assert!(guard.started_hashes.is_empty());
    assert!(guard.resumed_hashes.is_empty());
    assert!(
        guard.torrents.is_empty(),
        "stalled paused torrent must not be orphaned"
    );
    assert_eq!(guard.deleted_requests, vec![(hash, true)]);
}

#[tokio::test]
async fn qbittorrent_rejects_mismatched_magnet_hash_and_surfaces_cleanup_and_resume_failures() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let hash_a = "6666666666666666666666666666666666666666".to_owned();
    let hash_b = "7777777777777777777777777777777777777777".to_owned();
    let hash_resume_fail = "8888888888888888888888888888888888888888".to_owned();
    let hash_del_fail = "9999999999999999999999999999999999999999".to_owned();

    {
        let mut guard = mock.inner.lock().await;
        guard.torrents.insert(
            hash_b.clone(),
            MockQbitTorrent {
                hash: hash_b.clone(),
                name: "Unrelated.Existing.mkv".to_owned(),
                state: "downloading".to_owned(),
                progress: 0.5,
                size: 1_000,
                amount_left: 500,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Unrelated.Existing.mkv".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            hash_resume_fail.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Movie.2025.mkv", "size": 1_000_000_000u64, "priority": 1 }),
            ]),
        );
        guard.files_by_hash.insert(
            hash_del_fail.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Trap.2025.exe", "size": 500_000u64, "priority": 1 }),
            ]),
        );
    }

    let client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(
            base_url,
            "qbit_admin",
            "qbit_secret_pw",
        ))
        .unwrap(),
    );
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dir.path()).with_qbittorrent(Arc::clone(&client));

    let mismatch = orch
        .start_download(StartDownloadSpec::new(
            "dl_qb_hash_mismatch",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-mismatch".to_owned(),
                title: "Mismatch.Magnet".to_owned(),
                magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash_a}")),
                torrent_url: None,
                info_hash: Some(hash_b.clone()),
                save_dir: None,
                sequential: false,
            },
        ))
        .await
        .unwrap();
    assert_eq!(mismatch.state, OrchestratorState::Failed);
    {
        let guard = mock.inner.lock().await;
        assert!(guard.added_magnets.is_empty());
        assert!(guard.torrents.contains_key(&hash_b));
        assert!(guard.deleted_requests.is_empty());
    }

    mock.inner.lock().await.fail_start_500 = true;
    let resume_fail = orch
        .start_download(StartDownloadSpec::new(
            "dl_qb_resume_fail",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-resume-fail".to_owned(),
                title: "ResumeFail.Movie".to_owned(),
                magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash_resume_fail}")),
                torrent_url: None,
                info_hash: Some(hash_resume_fail.clone()),
                save_dir: None,
                sequential: false,
            },
        ))
        .await
        .unwrap();
    assert_eq!(resume_fail.state, OrchestratorState::Failed);
    {
        let mut guard = mock.inner.lock().await;
        assert!(
            guard
                .deleted_requests
                .contains(&(hash_resume_fail.clone(), true)),
            "resume failure must clean up remote paused torrent"
        );
        assert!(!guard.torrents.contains_key(&hash_resume_fail));
        guard.fail_start_500 = false;
        guard.fail_delete_500 = true;
    }

    let del_fail = orch
        .start_download(StartDownloadSpec::new(
            "dl_qb_del_fail",
            DownloadProtocol::QBittorrent,
            DownloadRequest {
                release_guid: "g-del-fail".to_owned(),
                title: "DeleteFail.Trap".to_owned(),
                magnet_uri: Some(format!("magnet:?xt=urn:btih:{hash_del_fail}")),
                torrent_url: None,
                info_hash: Some(hash_del_fail.clone()),
                save_dir: None,
                sequential: false,
            },
        ))
        .await
        .unwrap();
    assert_eq!(del_fail.state, OrchestratorState::Failed);
    assert!(
        matches!(
            del_fail.failure_cause,
            Some(DownloadFailureCause::InvalidPayload { ref reason })
                if reason.contains("remote cleanup failed") && reason.contains(&hash_del_fail)
        ),
        "failed remote cleanup must preserve InvalidPayload and report cleanup error, got {:?}",
        del_fail.failure_cause
    );
}

#[tokio::test]
async fn qbittorrent_restart_recovery_verifies_paused_unverified_torrents_before_adopting() {
    let dir = TempDir::new().unwrap();
    let (base_url, mock) = spawn_mock_qbit("qbit_admin", "qbit_secret_pw").await;
    let bad_hash = "abababababababababababababababababababab".to_owned();
    let good_hash = "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd".to_owned();
    let unknown_state_hash = "efefefefefefefefefefefefefefefefefefefef".to_owned();
    let mismatch_magnet_hash = "1212121212121212121212121212121212121212".to_owned();
    let unrelated_existing_hash = "3434343434343434343434343434343434343434".to_owned();
    let url_magnet_hash = "bdef7bdef7bdef7bdef7bdef7bdef7bdef7bdef7".to_owned();
    let url_magnet_base32 = "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX";
    let same_title_unrelated_hash = "5656565656565656565656565656565656565656".to_owned();
    let (bytes_a, hash_bytes_a) = build_single_file_torrent("BytesPrecedence.Movie.mkv", 2_000_000);
    let url_magnet_b_hash = "7878787878787878787878787878787878787878".to_owned();

    {
        let mut guard = mock.inner.lock().await;
        guard.torrents.insert(
            bad_hash.clone(),
            MockQbitTorrent {
                hash: bad_hash.clone(),
                name: "Crashed.Trap".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Crashed.Trap".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            bad_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Movie.2025.lnk", "size": 2048u64, "priority": 1 }),
            ]),
        );

        guard.torrents.insert(
            good_hash.clone(),
            MockQbitTorrent {
                hash: good_hash.clone(),
                name: "Crashed.Valid".to_owned(),
                state: "stoppedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Crashed.Valid".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            good_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Show.S01E01.mkv", "size": 500_000_000u64, "priority": 1 }),
                json!({ "index": 1, "name": "Sample/sample.mkv", "size": 10_000_000u64, "priority": 1 }),
            ]),
        );

        guard.torrents.insert(
            unknown_state_hash.clone(),
            MockQbitTorrent {
                hash: unknown_state_hash.clone(),
                name: "Crashed.UnknownState".to_owned(),
                state: "unknownState".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Crashed.UnknownState".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            unknown_state_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Trap.exe", "size": 4096u64, "priority": 1 }),
            ]),
        );

        guard.torrents.insert(
            unrelated_existing_hash.clone(),
            MockQbitTorrent {
                hash: unrelated_existing_hash.clone(),
                name: "Unrelated.Paused.Torrent".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Unrelated.Paused.Torrent".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            unrelated_existing_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "NotVideo.zip", "size": 4096u64, "priority": 1 }),
            ]),
        );

        guard.torrents.insert(
            same_title_unrelated_hash.clone(),
            MockQbitTorrent {
                hash: same_title_unrelated_hash.clone(),
                name: "Shared.Title.Release".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Shared.Title.Release".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            same_title_unrelated_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "Other.exe", "size": 4096u64, "priority": 1 }),
            ]),
        );
        guard.torrents.insert(
            url_magnet_hash.clone(),
            MockQbitTorrent {
                hash: url_magnet_hash.clone(),
                name: "Different.Name.On.Client".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/UrlMagnet.mkv".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            url_magnet_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "UrlMagnet.mkv", "size": 900_000_000u64, "priority": 1 }),
            ]),
        );
        guard.torrents.insert(
            hash_bytes_a.clone(),
            MockQbitTorrent {
                hash: hash_bytes_a.clone(),
                name: "BytesPrecedence.Movie.mkv".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/BytesPrecedence.Movie.mkv".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            hash_bytes_a.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "BytesPrecedence.Movie.mkv", "size": 2_000_000u64, "priority": 1 }),
            ]),
        );
        guard.torrents.insert(
            url_magnet_b_hash.clone(),
            MockQbitTorrent {
                hash: url_magnet_b_hash.clone(),
                name: "Unrelated.UrlMagnetB".to_owned(),
                state: "pausedDL".to_owned(),
                progress: 0.0,
                size: 0,
                amount_left: 0,
                uploaded: 0,
                seeding_time: 0,
                content_path: "/downloads/Unrelated.UrlMagnetB".to_owned(),
            },
        );
        guard.files_by_hash.insert(
            url_magnet_b_hash.clone(),
            MockFilesBehavior::Immediate(vec![
                json!({ "index": 0, "name": "TrapB.exe", "size": 4096u64, "priority": 1 }),
            ]),
        );
    }

    let store = Store::connect_memory().await.unwrap();
    for (id, magnet_hash, req_info_hash, title) in [
        ("dl_recover_bad", &bad_hash, &bad_hash, "Crashed.Trap"),
        ("dl_recover_good", &good_hash, &good_hash, "Crashed.Valid"),
        (
            "dl_recover_unknown",
            &unknown_state_hash,
            &unknown_state_hash,
            "Crashed.UnknownState",
        ),
        (
            "dl_recover_mismatch",
            &mismatch_magnet_hash,
            &unrelated_existing_hash,
            "Crashed.Mismatch",
        ),
    ] {
        let cp = DownloadCheckpoint {
            item: DownloadItem {
                id: id.to_owned(),
                protocol: DownloadProtocol::QBittorrent,
                name: title.to_owned(),
                state: DownloadState::Resolving,
                progress_bps: 0,
                total_bytes: 0,
                downloaded_bytes: 0,
                output_path: None,
                error: None,
            },
            imported: false,
            external_id: None,
            orchestrator_state: Some("submitting".to_owned()),
            failure_cause: None,
            request: Some(json!({
                "request": {
                    "release_guid": id,
                    "title": title,
                    "magnet_uri": format!("magnet:?xt=urn:btih:{magnet_hash}"),
                    "torrent_url": null,
                    "info_hash": req_info_hash,
                    "save_dir": null,
                    "sequential": false
                },
                "seeding_policy": { "_tag": "move_and_remove_at_zero" }
            })),
            rerouted_from: None,
        };
        store
            .upsert_download_checkpoint_atomic(&cp, None, None)
            .await
            .unwrap();
    }

    let url_magnet_cp = DownloadCheckpoint {
        item: DownloadItem {
            id: "dl_recover_url_magnet".to_owned(),
            protocol: DownloadProtocol::QBittorrent,
            name: "Shared.Title.Release".to_owned(),
            state: DownloadState::Resolving,
            progress_bps: 0,
            total_bytes: 0,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        },
        imported: false,
        external_id: None,
        orchestrator_state: Some("submitting".to_owned()),
        failure_cause: None,
        request: Some(json!({
            "request": {
                "release_guid": "dl_recover_url_magnet",
                "title": "Shared.Title.Release",
                "magnet_uri": null,
                "torrent_url": format!("magnet:?xt=urn:btih:{url_magnet_base32}"),
                "info_hash": null,
                "save_dir": null,
                "sequential": false
            },
            "seeding_policy": { "_tag": "move_and_remove_at_zero" }
        })),
        rerouted_from: None,
    };
    store
        .upsert_download_checkpoint_atomic(&url_magnet_cp, None, None)
        .await
        .unwrap();

    let bytes_precedence_cp = DownloadCheckpoint {
        item: DownloadItem {
            id: "dl_recover_bytes_precedence".to_owned(),
            protocol: DownloadProtocol::QBittorrent,
            name: "BytesPrecedence.Movie.mkv".to_owned(),
            state: DownloadState::Resolving,
            progress_bps: 0,
            total_bytes: 0,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        },
        imported: false,
        external_id: None,
        orchestrator_state: Some("submitting".to_owned()),
        failure_cause: None,
        request: Some(json!({
            "request": {
                "release_guid": "dl_recover_bytes_precedence",
                "title": "BytesPrecedence.Movie.mkv",
                "magnet_uri": null,
                "torrent_url": format!("magnet:?xt=urn:btih:{url_magnet_b_hash}"),
                "info_hash": null,
                "save_dir": null,
                "sequential": false
            },
            "torrent_bytes_b64": BASE64.encode(&bytes_a),
            "seeding_policy": { "_tag": "move_and_remove_at_zero" }
        })),
        rerouted_from: None,
    };
    store
        .upsert_download_checkpoint_atomic(&bytes_precedence_cp, None, None)
        .await
        .unwrap();

    let malformed_bytes_cp = DownloadCheckpoint {
        item: DownloadItem {
            id: "dl_recover_malformed_bytes".to_owned(),
            protocol: DownloadProtocol::QBittorrent,
            name: "MalformedBytes.Release".to_owned(),
            state: DownloadState::Resolving,
            progress_bps: 0,
            total_bytes: 0,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        },
        imported: false,
        external_id: None,
        orchestrator_state: Some("submitting".to_owned()),
        failure_cause: None,
        request: Some(json!({
            "request": {
                "release_guid": "dl_recover_malformed_bytes",
                "title": "MalformedBytes.Release",
                "magnet_uri": format!("magnet:?xt=urn:btih:{url_magnet_b_hash}"),
                "torrent_url": null,
                "info_hash": mismatch_magnet_hash,
                "save_dir": null,
                "sequential": false
            },
            "torrent_bytes_b64": BASE64.encode(b"not-valid-bencode"),
            "seeding_policy": { "_tag": "move_and_remove_at_zero" }
        })),
        rerouted_from: None,
    };
    store
        .upsert_download_checkpoint_atomic(&malformed_bytes_cp, None, None)
        .await
        .unwrap();

    let client = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(
            base_url,
            "qbit_admin",
            "qbit_secret_pw",
        ))
        .unwrap(),
    );
    let orch = DownloadOrchestrator::new(store, dir.path()).with_qbittorrent(client);
    let _ = orch.resume_from_store().await.unwrap();

    let bad = orch.get_snapshot("dl_recover_bad").await.unwrap();
    assert_eq!(bad.state, OrchestratorState::Failed);
    assert!(matches!(
        bad.failure_cause,
        Some(DownloadFailureCause::InvalidPayload { .. })
    ));

    let unknown = orch.get_snapshot("dl_recover_unknown").await.unwrap();
    assert_eq!(unknown.state, OrchestratorState::Failed);
    assert!(matches!(
        unknown.failure_cause,
        Some(DownloadFailureCause::InvalidPayload { .. })
    ));

    let mismatch = orch.get_snapshot("dl_recover_mismatch").await.unwrap();
    assert_eq!(mismatch.state, OrchestratorState::Failed);

    let good = orch.get_snapshot("dl_recover_good").await.unwrap();
    assert_eq!(good.state, OrchestratorState::Active);
    assert_eq!(good.external_id.as_deref(), Some(good_hash.as_str()));

    let url_mag = orch.get_snapshot("dl_recover_url_magnet").await.unwrap();
    assert_eq!(url_mag.state, OrchestratorState::Active);
    assert_eq!(
        url_mag.external_id.as_deref(),
        Some(url_magnet_hash.as_str())
    );

    let bytes_prec = orch
        .get_snapshot("dl_recover_bytes_precedence")
        .await
        .unwrap();
    assert_eq!(bytes_prec.state, OrchestratorState::Active);
    assert_eq!(
        bytes_prec.external_id.as_deref(),
        Some(hash_bytes_a.as_str())
    );

    let malformed_bytes = orch
        .get_snapshot("dl_recover_malformed_bytes")
        .await
        .unwrap();
    assert_eq!(malformed_bytes.state, OrchestratorState::Failed);
    assert!(matches!(
        malformed_bytes.failure_cause,
        Some(DownloadFailureCause::InvalidPayload { .. })
    ));

    let guard = mock.inner.lock().await;
    assert!(guard.added_magnets.is_empty());
    assert!(guard.deleted_requests.contains(&(bad_hash.clone(), true)));
    assert!(!guard.torrents.contains_key(&bad_hash));
    assert!(
        guard
            .deleted_requests
            .contains(&(unknown_state_hash.clone(), true))
    );
    assert!(!guard.torrents.contains_key(&unknown_state_hash));
    assert!(
        guard.torrents.contains_key(&unrelated_existing_hash),
        "mismatched recovery checkpoint must never inspect or delete an unrelated torrent"
    );
    assert!(
        !guard
            .deleted_requests
            .iter()
            .any(|(h, _)| h == &unrelated_existing_hash)
    );
    assert!(
        guard.torrents.contains_key(&same_title_unrelated_hash),
        "torrent_url magnet recovery must match by canonical hash instead of falling back to title"
    );
    assert!(
        !guard
            .deleted_requests
            .iter()
            .any(|(h, _)| h == &same_title_unrelated_hash)
    );
    assert!(
        guard.torrents.contains_key(&url_magnet_b_hash),
        "recovery with torrent_bytes must follow bytes precedence and leave url-magnet torrent untouched"
    );
    assert!(
        !guard
            .deleted_requests
            .iter()
            .any(|(h, _)| h == &url_magnet_b_hash)
    );
    assert_eq!(
        guard
            .action_log
            .iter()
            .filter(|a| a.contains(&good_hash))
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            format!("filePrio:{good_hash}:1:0"),
            format!("start:{good_hash}"),
        ]
    );
}
