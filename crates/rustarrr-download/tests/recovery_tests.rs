use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use rustarrr_domain::{DownloadItem, DownloadProtocol, DownloadRequest, DownloadState};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadOrchestrator, OrchestratorState, QBittorrentClient,
    QBittorrentConfig, RealDebridClient, RealDebridConfig, SeedingPolicy, StartDownloadSpec,
};
use rustarrr_store::{DownloadCheckpoint, Store};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

const HANG_GUARD: Duration = Duration::from_secs(15);

#[derive(Clone)]
struct RestartMockRd {
    base_url: String,
    add_calls: Arc<AtomicUsize>,
    ready: Arc<AtomicBool>,
    preexisting_hash: Option<String>,
    payload: Vec<u8>,
}

async fn spawn_restart_mock_rd(
    payload: Vec<u8>,
    preexisting_hash: Option<String>,
) -> RestartMockRd {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = RestartMockRd {
        base_url: format!("http://{addr}"),
        add_calls: Arc::new(AtomicUsize::new(0)),
        ready: Arc::new(AtomicBool::new(false)),
        preexisting_hash,
        payload,
    };

    let app = Router::new()
        .route(
            "/torrents",
            get(|State(st): State<RestartMockRd>| async move {
                if let Some(hash) = &st.preexisting_hash {
                    let is_ready = st.ready.load(Ordering::SeqCst);
                    return (
                        StatusCode::OK,
                        Json(json!([{
                            "id": "RD_PREEXIST_1",
                            "filename": "Preexisting.RD.Show.S01E01.mkv",
                            "hash": hash,
                            "bytes": st.payload.len(),
                            "status": if is_ready { "downloaded" } else { "downloading" },
                            "progress": if is_ready { 100.0 } else { 50.0 },
                            "files": [],
                            "links": [format!("{}/hoster/recovered", st.base_url)],
                        }])),
                    );
                }
                (StatusCode::OK, Json(json!([])))
            }),
        )
        .route(
            "/torrents/addMagnet",
            post(|State(st): State<RestartMockRd>, Form(_f): Form<HashMap<String, String>>| async move {
                st.add_calls.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::CREATED,
                    Json(json!({ "id": "RD_SURVIVE_1", "uri": format!("{}/torrents/info/RD_SURVIVE_1", st.base_url) })),
                )
            }),
        )
        .route(
            "/torrents/info/{id}",
            get(|State(st): State<RestartMockRd>, AxumPath(id): AxumPath<String>| async move {
                let is_ready = st.ready.load(Ordering::SeqCst);
                let status = if is_ready { "downloaded" } else { "downloading" };
                let progress = if is_ready { 100.0 } else { 40.0 };
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": id,
                        "filename": "Recovered.RD.Show.S01E01.mkv",
                        "hash": st.preexisting_hash.clone().unwrap_or_else(|| "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_owned()),
                        "bytes": st.payload.len(),
                        "status": status,
                        "progress": progress,
                        "files": [],
                        "links": [format!("{}/hoster/recovered", st.base_url)],
                    })),
                )
            }),
        )
        .route(
            "/unrestrict/link",
            post(|State(st): State<RestartMockRd>, Form(_f): Form<HashMap<String, String>>| async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "UN_REC_1",
                        "filename": "Recovered.RD.Show.S01E01.mkv",
                        "filesize": st.payload.len(),
                        "download": format!("{}/cdn/recovered.mkv", st.base_url),
                    })),
                )
            }),
        )
        .route(
            "/cdn/recovered.mkv",
            get(|State(st): State<RestartMockRd>| async move {
                (StatusCode::OK, Bytes::from(st.payload.clone()))
            }),
        )
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    state
}

#[derive(Clone)]
struct ReconcileMockQbit {
    base_url: String,
    add_calls: Arc<AtomicUsize>,
    fail_info_503: Arc<AtomicBool>,
    preexisting_hash: String,
}

async fn spawn_reconcile_mock_qbit(preexisting_hash: &str) -> ReconcileMockQbit {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ReconcileMockQbit {
        base_url: format!("http://{addr}"),
        add_calls: Arc::new(AtomicUsize::new(0)),
        fail_info_503: Arc::new(AtomicBool::new(false)),
        preexisting_hash: preexisting_hash.to_owned(),
    };

    let app =
        Router::new()
            .route(
                "/api/v2/auth/login",
                post(|| async {
                    let mut headers = HeaderMap::new();
                    headers.insert("set-cookie", "SID=rec-sid-1; Path=/".parse().unwrap());
                    (StatusCode::OK, headers, "Ok.")
                }),
            )
            .route(
                "/api/v2/torrents/add",
                post(|State(st): State<ReconcileMockQbit>| async move {
                    st.add_calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "Ok.")
                }),
            )
            .route(
                "/api/v2/torrents/info",
                get(
                    |State(st): State<ReconcileMockQbit>,
                     Query(_q): Query<HashMap<String, String>>| async move {
                        if st.fail_info_503.load(Ordering::SeqCst) {
                            return (StatusCode::SERVICE_UNAVAILABLE, Json(json!("transient")));
                        }
                        (
                            StatusCode::OK,
                            Json(json!([{
                                "hash": st.preexisting_hash,
                                "name": "Preexisting.QBit.Show.mkv",
                                "state": "uploading",
                                "progress": 1.0,
                                "size": 1024,
                                "total_size": 1024,
                                "downloaded": 1024,
                                "completed": 1024,
                                "amount_left": 0,
                                "uploaded": 0,
                                "ratio": 0.0,
                                "seeding_time": 0,
                                "content_path": "/downloads/Preexisting.QBit.Show.mkv"
                            }])),
                        )
                    },
                ),
            )
            .route("/api/v2/torrents/stop", post(|| async { StatusCode::OK }))
            .route("/api/v2/torrents/delete", post(|| async { StatusCode::OK }))
            .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    state
}

async fn make_seeder(dir: &std::path::Path) -> (Arc<Session>, SocketAddr) {
    let opts = SessionOptions {
        dht: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        ipv4_only: true,
        listen: Some(ListenerOptions {
            mode: ListenerMode::TcpOnly,
            listen_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            enable_upnp_port_forwarding: false,
            ipv4_only: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let session = Session::new_with_opts(dir.to_path_buf(), opts)
        .await
        .unwrap();
    let addr = session.listen_addr().unwrap();
    (session, addr)
}

#[tokio::test]
async fn surrealkv_restart_resumes_rd_and_bt_downloads_without_duplicate_submissions() {
    let db_dir = TempDir::new().unwrap();
    let out_dir = TempDir::new().unwrap();
    let seeder_dir = TempDir::new().unwrap();

    let rd_payload = b"recovered-real-debrid-video-bytes-9876543210".to_vec();
    let bt_payload: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 29 + 3) % 239) as u8)
        .collect();

    let rd_mock = spawn_restart_mock_rd(rd_payload.clone(), None).await;

    let bt_src = seeder_dir.path().join("Recovered.BT.Movie.mkv");
    tokio::fs::write(&bt_src, &bt_payload).await.unwrap();
    let (seeder, seeder_addr) = make_seeder(seeder_dir.path()).await;
    let (created, seeder_handle) = seeder
        .create_and_serve_torrent(
            &bt_src,
            CreateTorrentOptions {
                name: Some("Recovered.BT.Movie.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    seeder_handle.wait_until_initialized().await.unwrap();
    let bt_torrent_bytes = created.as_bytes().unwrap().to_vec();

    {
        let store = Store::connect_surrealkv(db_dir.path()).await.unwrap();
        let rd = Arc::new(
            RealDebridClient::new(
                RealDebridConfig::new("tok-restart", out_dir.path())
                    .with_base_url(&rd_mock.base_url)
                    .with_allow_insecure_http_for_tests(true),
            )
            .unwrap(),
        );
        let bt = Arc::new(
            BitTorrentClient::new(
                BitTorrentConfig::new(out_dir.path())
                    .with_listen_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                    .with_disable_dht(true)
                    .with_disable_trackers(true)
                    .with_disable_lsd(true)
                    .with_seeding_policy(SeedingPolicy::MoveAndRemoveAtZero)
                    .with_initial_peers(vec![seeder_addr]),
            )
            .await
            .unwrap(),
        );

        let orch = DownloadOrchestrator::new(store.clone(), out_dir.path())
            .with_real_debrid(rd)
            .with_bittorrent(Arc::clone(&bt));

        let rd_req = DownloadRequest {
            release_guid: "rel-rd-rec".to_owned(),
            title: "Recovered.RD.Show.S01E01.mkv".to_owned(),
            magnet_uri: Some(
                "magnet:?xt=urn:btih:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_owned(),
            ),
            torrent_url: None,
            info_hash: Some("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_owned()),
            save_dir: Some(out_dir.path().to_string_lossy().into_owned()),
            sequential: false,
        };
        let rd_snap = orch
            .start_download(StartDownloadSpec::new(
                "dl_rec_rd",
                DownloadProtocol::RealDebrid,
                rd_req,
            ))
            .await
            .unwrap();
        assert_eq!(rd_snap.state, OrchestratorState::WaitingCache);
        assert_eq!(rd_snap.external_id.as_deref(), Some("RD_SURVIVE_1"));

        let rd_poll = orch.poll_download("dl_rec_rd").await.unwrap();
        assert_eq!(rd_poll.state, OrchestratorState::WaitingCache);
        assert_eq!(rd_poll.progress_bps, 4000);

        let bt_req = DownloadRequest {
            release_guid: "rel-bt-rec".to_owned(),
            title: "Recovered.BT.Movie.mkv".to_owned(),
            magnet_uri: None,
            torrent_url: None,
            info_hash: Some(created.info_hash().as_string()),
            save_dir: Some(out_dir.path().to_string_lossy().into_owned()),
            sequential: false,
        };
        let bt_snap = orch
            .start_download(
                StartDownloadSpec::new("dl_rec_bt", DownloadProtocol::BitTorrent, bt_req)
                    .with_torrent_bytes(bt_torrent_bytes.clone()),
            )
            .await
            .unwrap();
        assert_eq!(bt_snap.state, OrchestratorState::Active);

        bt.shutdown_now();
        drop(orch);
        store.shutdown().await.unwrap();
    }

    assert_eq!(rd_mock.add_calls.load(Ordering::SeqCst), 1);

    rd_mock.ready.store(true, Ordering::SeqCst);

    let store2 = Store::connect_surrealkv(db_dir.path()).await.unwrap();
    let rd2 = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("tok-restart", out_dir.path())
                .with_base_url(&rd_mock.base_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let bt2 = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(out_dir.path())
                .with_listen_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true)
                .with_seeding_policy(SeedingPolicy::MoveAndRemoveAtZero)
                .with_initial_peers(vec![seeder_addr]),
        )
        .await
        .unwrap(),
    );

    let orch2 = DownloadOrchestrator::new(store2.clone(), out_dir.path())
        .with_real_debrid(rd2)
        .with_bittorrent(Arc::clone(&bt2));

    let recovered = orch2.resume_from_store().await.unwrap();
    assert_eq!(recovered.len(), 2);

    let dedup = orch2
        .start_download(StartDownloadSpec::new(
            "dl_rec_rd",
            DownloadProtocol::RealDebrid,
            DownloadRequest {
                release_guid: "rel-rd-rec".to_owned(),
                title: "Recovered.RD.Show.S01E01.mkv".to_owned(),
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_owned(),
                ),
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        ))
        .await
        .unwrap();
    assert_eq!(dedup.external_id.as_deref(), Some("RD_SURVIVE_1"));

    let rd_done = orch2.poll_download("dl_rec_rd").await.unwrap();
    assert_eq!(rd_done.state, OrchestratorState::Completed);
    assert_eq!(
        rd_mock.add_calls.load(Ordering::SeqCst),
        1,
        "restart recovery must never re-submit an already-submitted RD torrent"
    );
    let rd_file = rd_done.output_path.expect("RD output path");
    assert_eq!(tokio::fs::read(&rd_file).await.unwrap(), rd_payload);

    let bt_hash = created.info_hash().as_string();
    let handle = bt2.get_handle(&bt_hash).expect("BT torrent re-attached");
    tokio::time::timeout(HANG_GUARD, handle.wait_until_completed())
        .await
        .expect("resumed BT torrent timed out")
        .unwrap();

    let bt_done = orch2.poll_download("dl_rec_bt").await.unwrap();
    assert_eq!(bt_done.state, OrchestratorState::Completed);
    assert!(
        bt2.get_handle(&bt_hash).is_none(),
        "ratio-0 policy removes torrent from librqbit upon completion"
    );
    let bt_file = bt_done.output_path.expect("BT output path");
    assert_eq!(tokio::fs::read(&bt_file).await.unwrap(), bt_payload);

    let checkpoints = store2.list_download_checkpoints().await.unwrap();
    assert_eq!(checkpoints.len(), 2);
    assert!(
        checkpoints
            .iter()
            .all(|cp| cp.orchestrator_state.as_deref() == Some("completed"))
    );
    let events = store2.events_after(0).await.unwrap();
    assert!(
        events
            .iter()
            .filter(|e| e.event_type == "download.completed")
            .count()
            >= 2
    );

    bt2.shutdown_now();
    seeder.cancellation_token().cancel();
    drop(orch2);
    store2.shutdown().await.unwrap();
}

#[tokio::test]
async fn surrealkv_recovery_adopts_submitting_job_and_propagates_transient_lookup_errors() {
    let db_dir = TempDir::new().unwrap();
    let out_dir = TempDir::new().unwrap();
    let rd_hash = "9999999999999999999999999999999999999999";
    let qb_hash = "8888888888888888888888888888888888888888";

    let rd_payload = b"adopted-rd-after-crash-before-checkpoint".to_vec();
    let rd_mock = spawn_restart_mock_rd(rd_payload.clone(), Some(rd_hash.to_owned())).await;
    rd_mock.ready.store(true, Ordering::SeqCst);
    let qb_mock = spawn_reconcile_mock_qbit(qb_hash).await;

    {
        let store = Store::connect_surrealkv(db_dir.path()).await.unwrap();
        let rd_cp = DownloadCheckpoint {
            item: DownloadItem {
                id: "dl_crash_rd".to_owned(),
                protocol: DownloadProtocol::RealDebrid,
                name: "Preexisting.RD.Show.S01E01.mkv".to_owned(),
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
                    "release_guid": "rel-crash-rd",
                    "title": "Preexisting.RD.Show.S01E01.mkv",
                    "magnet_uri": format!("magnet:?xt=urn:btih:{rd_hash}"),
                    "torrent_url": null,
                    "info_hash": rd_hash,
                    "save_dir": out_dir.path().to_string_lossy(),
                    "sequential": false
                },
                "seeding_policy": { "_tag": "move_and_remove_at_zero" }
            })),
            rerouted_from: None,
        };
        store
            .upsert_download_checkpoint_atomic(&rd_cp, None, None)
            .await
            .unwrap();

        let qb_cp = DownloadCheckpoint {
            item: DownloadItem {
                id: "dl_crash_qb".to_owned(),
                protocol: DownloadProtocol::QBittorrent,
                name: "Preexisting.QBit.Show.mkv".to_owned(),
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
                    "release_guid": "rel-crash-qb",
                    "title": "Preexisting.QBit.Show.mkv",
                    "magnet_uri": format!("magnet:?xt=urn:btih:{qb_hash}"),
                    "torrent_url": null,
                    "info_hash": qb_hash,
                    "save_dir": out_dir.path().to_string_lossy(),
                    "sequential": false
                },
                "seeding_policy": { "_tag": "move_and_remove_at_zero" }
            })),
            rerouted_from: None,
        };
        store
            .upsert_download_checkpoint_atomic(&qb_cp, None, None)
            .await
            .unwrap();
        store.shutdown().await.unwrap();
    }

    let store = Store::connect_surrealkv(db_dir.path()).await.unwrap();
    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("tok", out_dir.path())
                .with_base_url(&rd_mock.base_url)
                .with_allow_insecure_http_for_tests(true),
        )
        .unwrap(),
    );
    let qb = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(&qb_mock.base_url, "u", "p")).unwrap(),
    );
    let orch = DownloadOrchestrator::new(store.clone(), out_dir.path())
        .with_real_debrid(rd)
        .with_qbittorrent(qb);

    qb_mock.fail_info_503.store(true, Ordering::SeqCst);
    assert!(
        orch.resume_from_store().await.is_err(),
        "transient qBittorrent lookup failure must propagate instead of blindly resubmitting"
    );
    assert_eq!(qb_mock.add_calls.load(Ordering::SeqCst), 0);

    qb_mock.fail_info_503.store(false, Ordering::SeqCst);
    let recovered = orch.resume_from_store().await.unwrap();
    assert_eq!(recovered.len(), 2);

    assert_eq!(rd_mock.add_calls.load(Ordering::SeqCst), 0);
    assert_eq!(qb_mock.add_calls.load(Ordering::SeqCst), 0);

    let rd_snap = orch.get_snapshot("dl_crash_rd").await.unwrap();
    assert_eq!(rd_snap.external_id.as_deref(), Some("RD_PREEXIST_1"));
    let qb_snap = orch.get_snapshot("dl_crash_qb").await.unwrap();
    assert_eq!(qb_snap.external_id.as_deref(), Some(qb_hash));

    let rd_done = orch.poll_download("dl_crash_rd").await.unwrap();
    assert_eq!(rd_done.state, OrchestratorState::Completed);
    assert_eq!(
        tokio::fs::read(rd_done.output_path.unwrap()).await.unwrap(),
        rd_payload
    );

    let qb_done = orch.poll_download("dl_crash_qb").await.unwrap();
    assert_eq!(qb_done.state, OrchestratorState::Completed);
    assert_eq!(rd_mock.add_calls.load(Ordering::SeqCst), 0);
    assert_eq!(qb_mock.add_calls.load(Ordering::SeqCst), 0);

    drop(orch);
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn surrealkv_recovery_never_adopts_mismatched_hash_or_ambiguous_qbit_torrent() {
    let db_dir = TempDir::new().unwrap();
    let out_dir = TempDir::new().unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let add_calls = Arc::new(AtomicUsize::new(0));
    let add_calls_srv = Arc::clone(&add_calls);

    let app = Router::new()
        .route(
            "/api/v2/auth/login",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("set-cookie", "SID=strict-sid; Path=/".parse().unwrap());
                (StatusCode::OK, headers, "Ok.")
            }),
        )
        .route(
            "/api/v2/torrents/add",
            post(move || {
                let c = Arc::clone(&add_calls_srv);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, "Ok.")
                }
            }),
        )
        .route(
            "/api/v2/torrents/files",
            get(|| async {
                Json(json!([{
                    "index": 0,
                    "name": "Same.Title.mkv",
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
            get(|Query(q): Query<HashMap<String, String>>| async move {
                let all = vec![
                    json!({
                        "hash": "1212121212121212121212121212121212121212",
                        "name": "Same.Title.mkv",
                        "state": "downloading",
                        "progress": 0.2,
                        "size": 1000,
                        "total_size": 1000,
                        "downloaded": 200,
                        "completed": 200,
                        "amount_left": 800,
                        "uploaded": 0,
                        "ratio": 0.0,
                        "seeding_time": 0,
                    }),
                    json!({
                        "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "name": "Ambiguous.Show.mkv",
                        "state": "downloading",
                        "progress": 0.1,
                        "size": 1000,
                        "total_size": 1000,
                        "downloaded": 100,
                        "completed": 100,
                        "amount_left": 900,
                        "uploaded": 0,
                        "ratio": 0.0,
                        "seeding_time": 0,
                    }),
                    json!({
                        "hash": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                        "name": "Ambiguous.Show.mkv",
                        "state": "downloading",
                        "progress": 0.3,
                        "size": 1000,
                        "total_size": 1000,
                        "downloaded": 300,
                        "completed": 300,
                        "amount_left": 700,
                        "uploaded": 0,
                        "ratio": 0.0,
                        "seeding_time": 0,
                    }),
                ];
                let filtered: Vec<_> = match q.get("hashes") {
                    Some(h) => all
                        .into_iter()
                        .filter(|v| v["hash"].as_str() == Some(h.as_str()))
                        .collect(),
                    None => all,
                };
                (StatusCode::OK, Json(serde_json::Value::Array(filtered)))
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let ambiguous_torrent_path = out_dir.path().join("ambiguous.torrent");
    {
        let mut torrent = Vec::new();
        let name = b"Ambiguous.Show.mkv";
        torrent.extend_from_slice(b"d8:announce10:http://loc4:infod6:lengthi1048576e4:name");
        torrent.extend_from_slice(name.len().to_string().as_bytes());
        torrent.push(b':');
        torrent.extend_from_slice(name);
        torrent.extend_from_slice(b"12:piece lengthi1048576e6:pieces20:");
        torrent.extend_from_slice(&[0u8; 20]);
        torrent.extend_from_slice(b"ee");
        tokio::fs::write(&ambiguous_torrent_path, torrent)
            .await
            .unwrap();
    }

    let target_hash = "3434343434343434343434343434343434343434";
    {
        let store = Store::connect_surrealkv(db_dir.path()).await.unwrap();
        let mismatch_cp = DownloadCheckpoint {
            item: DownloadItem {
                id: "dl_hash_mismatch".to_owned(),
                protocol: DownloadProtocol::QBittorrent,
                name: "Same.Title.mkv".to_owned(),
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
                    "release_guid": "rel-mismatch",
                    "title": "Same.Title.mkv",
                    "magnet_uri": format!("magnet:?xt=urn:btih:{target_hash}"),
                    "torrent_url": null,
                    "info_hash": target_hash,
                    "save_dir": null,
                    "sequential": false
                },
                "seeding_policy": { "_tag": "move_and_remove_at_zero" }
            })),
            rerouted_from: None,
        };
        store
            .upsert_download_checkpoint_atomic(&mismatch_cp, None, None)
            .await
            .unwrap();

        let ambiguous_cp = DownloadCheckpoint {
            item: DownloadItem {
                id: "dl_ambiguous_title".to_owned(),
                protocol: DownloadProtocol::QBittorrent,
                name: "Ambiguous.Show.mkv".to_owned(),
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
                    "release_guid": "rel-ambiguous",
                    "title": "Ambiguous.Show.mkv",
                    "magnet_uri": null,
                    "torrent_url": format!("file://{}", ambiguous_torrent_path.display()),
                    "info_hash": null,
                    "save_dir": null,
                    "sequential": false
                },
                "seeding_policy": { "_tag": "move_and_remove_at_zero" }
            })),
            rerouted_from: None,
        };
        store
            .upsert_download_checkpoint_atomic(&ambiguous_cp, None, None)
            .await
            .unwrap();
        store.shutdown().await.unwrap();
    }

    let store = Store::connect_surrealkv(db_dir.path()).await.unwrap();
    let qb = Arc::new(
        QBittorrentClient::new(QBittorrentConfig::new(format!("http://{addr}"), "u", "p")).unwrap(),
    );
    let orch = DownloadOrchestrator::new(store.clone(), out_dir.path()).with_qbittorrent(qb);

    let recovered = orch.resume_from_store().await.unwrap();
    assert_eq!(recovered.len(), 2);

    let mismatch_snap = orch.get_snapshot("dl_hash_mismatch").await.unwrap();
    assert_eq!(
        mismatch_snap.external_id.as_deref(),
        Some(target_hash),
        "recovery must never adopt a same-title torrent with a different info-hash"
    );

    let ambiguous_snap = orch.get_snapshot("dl_ambiguous_title").await.unwrap();
    assert_ne!(
        ambiguous_snap.external_id.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_ne!(
        ambiguous_snap.external_id.as_deref(),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert_eq!(add_calls.load(Ordering::SeqCst), 2);

    drop(orch);
    store.shutdown().await.unwrap();
}
