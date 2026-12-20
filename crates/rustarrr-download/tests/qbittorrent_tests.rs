use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use rustarrr_domain::{DownloadClient, DownloadProtocol, DownloadRequest, DownloadState};
use rustarrr_download::{QBitSeedingOutcome, QBittorrentClient, QBittorrentConfig, SeedingPolicy};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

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
    torrents: HashMap<String, MockQbitTorrent>,
    added_magnets: Vec<String>,
    added_torrent_bytes: Vec<(String, usize)>,
    last_ratio_limit: Option<String>,
    last_seeding_time_limit: Option<String>,
    last_sequential: Option<String>,
    stopped_hashes: Vec<String>,
    deleted_requests: Vec<(String, bool)>,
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
            _ => {
                let _ = field.bytes().await;
            }
        }
    }

    let mut guard = state.inner.lock().await;
    guard.last_ratio_limit = ratio_limit;
    guard.last_seeding_time_limit = seeding_time_limit;
    guard.last_sequential = sequential;

    if let Some(magnet) = urls {
        guard.added_magnets.push(magnet);
        let hash = "1111111111111111111111111111111111111111".to_owned();
        guard.torrents.insert(
            hash.clone(),
            MockQbitTorrent {
                hash,
                name: "Magnet.Movie.1080p.mkv".to_owned(),
                state: "downloading".to_owned(),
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
        guard.added_torrent_bytes.push((fname, bytes.len()));
        let hash = "2222222222222222222222222222222222222222".to_owned();
        guard.torrents.insert(
            hash.clone(),
            MockQbitTorrent {
                hash,
                name: "Bytes.Episode.S01E01.mkv".to_owned(),
                state: "uploading".to_owned(),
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
    if let Some(hashes) = form.get("hashes") {
        let delete_files = form.get("deleteFiles").is_some_and(|v| v == "true");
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
            torrents: HashMap::new(),
            added_magnets: Vec::new(),
            added_torrent_bytes: Vec::new(),
            last_ratio_limit: None,
            last_seeding_time_limit: None,
            last_sequential: None,
            stopped_hashes: Vec::new(),
            deleted_requests: Vec::new(),
        })),
        login_calls: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route("/api/v2/auth/login", post(qbit_login))
        .route("/api/v2/torrents/add", post(qbit_add))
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

    client
        .add_torrent_bytes(
            "Bytes.Episode.S01E01",
            b"d8:announce10:http://loc4:infod4:name4:testee".to_vec(),
            Some("/downloads"),
            false,
        )
        .await
        .unwrap();

    let listed = client.list().await.unwrap();
    assert_eq!(listed.len(), 2);

    let hash_bytes = "2222222222222222222222222222222222222222";
    let seed_check = client
        .enforce_seeding_policy(
            hash_bytes,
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
        .enforce_seeding_policy(hash_bytes, SeedingPolicy::MoveAndRemoveAtZero)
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
        assert!(guard.stopped_hashes.contains(&hash_bytes.to_owned()));
        assert!(
            guard
                .deleted_requests
                .contains(&(hash_bytes.to_owned(), false))
        );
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
    let torrent_path = dir.path().join("sample.torrent");
    tokio::fs::write(
        &torrent_path,
        b"d8:announce10:http://loc4:infod4:name4:testee",
    )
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
