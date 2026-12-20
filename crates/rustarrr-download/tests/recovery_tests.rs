use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use rustarrr_domain::{DownloadProtocol, DownloadRequest};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DownloadOrchestrator, OrchestratorState, RealDebridClient,
    RealDebridConfig, SeedingPolicy, StartDownloadSpec,
};
use rustarrr_store::Store;
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

const HANG_GUARD: Duration = Duration::from_secs(15);

#[derive(Clone)]
struct RestartMockRd {
    base_url: String,
    add_calls: Arc<AtomicUsize>,
    ready: Arc<AtomicBool>,
    payload: Vec<u8>,
}

async fn spawn_restart_mock_rd(payload: Vec<u8>) -> RestartMockRd {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = RestartMockRd {
        base_url: format!("http://{addr}"),
        add_calls: Arc::new(AtomicUsize::new(0)),
        ready: Arc::new(AtomicBool::new(false)),
        payload,
    };

    let app = Router::new()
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
                        "hash": "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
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

    let rd_mock = spawn_restart_mock_rd(rd_payload.clone()).await;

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
                    .with_base_url(&rd_mock.base_url),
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
            RealDebridConfig::new("tok-restart", out_dir.path()).with_base_url(&rd_mock.base_url),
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
