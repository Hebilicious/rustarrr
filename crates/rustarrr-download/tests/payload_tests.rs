use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Form, Json, Router};
use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use proptest::prelude::*;
use rustarrr_domain::{DownloadClient, DownloadProtocol, DownloadRequest};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, DownloadFailureCause,
    DownloadOrchestrator, OrchestratorState, PayloadExpectation, PayloadRejection,
    QBittorrentClient, QBittorrentConfig, RdTorrentFile, RealDebridClient, RealDebridConfig,
    SeedingPolicy, StartDownloadSpec, TorrentFileEntry, inspect_torrent_bytes,
    inspect_torrent_files, select_video_file_ids,
};
use rustarrr_store::Store;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const HANG_GUARD: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
enum SyntheticFileKind {
    Video { ext: &'static str, bytes: u64 },
    RarbgGroupVideo { ext: &'static str, bytes: u64 },
    SampleVideo { marker: &'static str, bytes: u64 },
    PromoClip { stem: &'static str, bytes: u64 },
    Sidecar { ext: &'static str, bytes: u64 },
    Executable { ext: &'static str, bytes: u64 },
    Iso { bytes: u64 },
    Archive { ext: &'static str, bytes: u64 },
}

fn arb_file_kind() -> impl Strategy<Value = SyntheticFileKind> {
    prop_oneof![
        4 => (
            prop::sample::select(vec!["mkv", "mp4", "m4v", "avi", "ts", "webm"]),
            prop_oneof![1 => Just(0u64), 4 => 1u64..=10_000_000u64]
        ).prop_map(|(ext, bytes)| SyntheticFileKind::Video { ext, bytes }),
        1 => (
            prop::sample::select(vec!["mkv", "mp4"]),
            1024u64..=5_000_000u64
        ).prop_map(|(ext, bytes)| SyntheticFileKind::RarbgGroupVideo { ext, bytes }),
        2 => (
            prop::sample::select(vec!["sample", "trailer", "featurette", "preview"]),
            1024u64..=5_000_000u64
        ).prop_map(|(marker, bytes)| SyntheticFileKind::SampleVideo { marker, bytes }),
        1 => (
            prop::sample::select(vec!["RARBG.com", "RARBG", "RARBG_DO_NOT_MIRROR"]),
            1024u64..=5_000_000u64
        ).prop_map(|(stem, bytes)| SyntheticFileKind::PromoClip { stem, bytes }),
        2 => (
            prop::sample::select(vec!["nfo", "txt", "srt", "jpg"]),
            10u64..=50_000u64
        ).prop_map(|(ext, bytes)| SyntheticFileKind::Sidecar { ext, bytes }),
        1 => (
            prop::sample::select(vec![
                "exe", "bat", "cmd", "com", "scr", "pif", "lnk", "msi", "vbs", "js", "ps1", "apk",
                "dmg",
            ]),
            100u64..=5_000_000u64
        ).prop_map(|(ext, bytes)| SyntheticFileKind::Executable { ext, bytes }),
        1 => (100u64..=5_000_000u64).prop_map(|bytes| SyntheticFileKind::Iso { bytes }),
        1 => (
            prop::sample::select(vec!["rar", "zip", "7z", "r00"]),
            100u64..=5_000_000u64
        ).prop_map(|(ext, bytes)| SyntheticFileKind::Archive { ext, bytes }),
    ]
}

fn arb_expectation() -> impl Strategy<Value = PayloadExpectation> {
    prop_oneof![
        Just(PayloadExpectation::AnyVideo),
        Just(PayloadExpectation::SingleMedia),
        (1usize..=6).prop_map(|min_episodes| PayloadExpectation::SeasonPack { min_episodes }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(250))]

    #[test]
    fn payload_verifier_matches_independent_security_and_expectation_oracle(
        kinds in prop::collection::vec(arb_file_kind(), 0..=10),
        expectation in arb_expectation(),
    ) {
        let mut entries = Vec::with_capacity(kinds.len());
        let mut has_exec = false;
        let mut has_iso = false;
        let mut has_archive = false;
        let mut expected_playable_ids = Vec::new();
        let mut expected_sample_count = 0usize;

        for (idx, kind) in kinds.iter().enumerate() {
            let id = (idx as u64) + 1;
            let (path, bytes) = match kind {
                SyntheticFileKind::Video { ext, bytes } => {
                    if *bytes > 0 {
                        expected_playable_ids.push(id);
                    }
                    (format!("/Show/Episode.{id:02}.{ext}"), *bytes)
                }
                SyntheticFileKind::RarbgGroupVideo { ext, bytes } => {
                    expected_playable_ids.push(id);
                    (format!("/Movie.2024.1080p.BluRay-RARBG.{id}.{ext}"), *bytes)
                }
                SyntheticFileKind::SampleVideo { marker, bytes } => {
                    expected_sample_count += 1;
                    (format!("/Show/{marker}/clip_{id}.mkv"), *bytes)
                }
                SyntheticFileKind::PromoClip { stem, bytes } => {
                    expected_sample_count += 1;
                    (format!("/{stem}.mp4"), *bytes)
                }
                SyntheticFileKind::Sidecar { ext, bytes } => {
                    (format!("/Show/readme_{id}.{ext}"), *bytes)
                }
                SyntheticFileKind::Executable { ext, bytes } => {
                    has_exec = true;
                    (format!("/Show/Movie.1080p.mkv.{ext}"), *bytes)
                }
                SyntheticFileKind::Iso { bytes } => {
                    has_iso = true;
                    (format!("/Show/disc_{id}.iso"), *bytes)
                }
                SyntheticFileKind::Archive { ext, bytes } => {
                    has_archive = true;
                    (format!("/Show/archive_{id}.{ext}"), *bytes)
                }
            };
            entries.push(TorrentFileEntry { id, path, bytes });
        }

        let rd_files: Vec<RdTorrentFile> = entries
            .iter()
            .map(|e| RdTorrentFile {
                id: e.id,
                path: e.path.clone(),
                bytes: e.bytes,
                selected: 0,
            })
            .collect();

        let res = inspect_torrent_files(&entries, expectation, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES);
        let selected_any = select_video_file_ids(&rd_files, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES);

        if entries.is_empty() {
            prop_assert_eq!(res, Err(PayloadRejection::EmptyTorrent));
            prop_assert!(selected_any.is_empty());
        } else if has_exec {
            let is_malware = matches!(res, Err(PayloadRejection::MalwareTrap { .. }));
            prop_assert!(is_malware);
            prop_assert!(selected_any.is_empty());
        } else if expected_playable_ids.is_empty() {
            prop_assert!(selected_any.is_empty());
            if has_iso {
                let is_malware = matches!(res, Err(PayloadRejection::MalwareTrap { .. }));
                prop_assert!(is_malware);
            } else if has_archive {
                let is_archive = matches!(res, Err(PayloadRejection::ArchiveOnly { .. }));
                prop_assert!(is_archive);
            } else {
                prop_assert_eq!(
                    res,
                    Err(PayloadRejection::NoPlayableVideo {
                        sample_count: expected_sample_count,
                        total_files: entries.len(),
                    })
                );
            }
        } else {
            prop_assert_eq!(selected_any, expected_playable_ids.clone());
            let count = expected_playable_ids.len();
            let expectation_ok = match expectation {
                PayloadExpectation::AnyVideo => true,
                PayloadExpectation::SingleMedia => count == 1,
                PayloadExpectation::SeasonPack { min_episodes } => count >= min_episodes.max(1),
            };
            if expectation_ok {
                let verified = res.unwrap();
                prop_assert_eq!(verified.selected_file_ids, expected_playable_ids);
                prop_assert_eq!(verified.playable_video_count, count);
                prop_assert_eq!(verified.skipped_sample_count, expected_sample_count);
            } else {
                prop_assert_eq!(
                    res,
                    Err(PayloadRejection::ExpectationMismatch {
                        expectation,
                        playable_video_count: count,
                    })
                );
            }
        }
    }
}

async fn make_loopback_seeder(dir: &std::path::Path) -> (Arc<Session>, SocketAddr) {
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
        .expect("start loopback seeder");
    let addr = session.listen_addr().expect("seeder listen addr");
    (session, addr)
}

#[test]
fn select_video_file_ids_preserves_rarbg_group_and_inspect_bytes_rejects_malformed() {
    let rarbg_files = vec![
        RdTorrentFile {
            id: 1,
            path: "/Inception.2010.1080p.BluRay.H264.AAC-RARBG.mp4".to_owned(),
            bytes: 2_000_000_000,
            selected: 0,
        },
        RdTorrentFile {
            id: 2,
            path: "/RARBG.com.mp4".to_owned(),
            bytes: 2_000_000,
            selected: 0,
        },
        RdTorrentFile {
            id: 3,
            path: "/Subs/English.srt".to_owned(),
            bytes: 40_000,
            selected: 0,
        },
    ];
    assert_eq!(
        select_video_file_ids(&rarbg_files, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES),
        vec![1]
    );

    let junk_only = vec![
        RdTorrentFile {
            id: 1,
            path: "/README.txt".to_owned(),
            bytes: 1_000,
            selected: 0,
        },
        RdTorrentFile {
            id: 2,
            path: "/release.rar".to_owned(),
            bytes: 1_400_000_000,
            selected: 0,
        },
    ];
    assert!(
        select_video_file_ids(&junk_only, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES).is_empty(),
        "select_video_file_ids must never fall back to non-video or archive files"
    );

    assert!(matches!(
        inspect_torrent_bytes(
            b"not-valid-bencode",
            PayloadExpectation::AnyVideo,
            DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
        ),
        Err(PayloadRejection::MalformedTorrent { .. })
    ));
}

#[derive(Clone)]
struct RejectMockRd {
    base_url: String,
    files_by_id: Arc<Mutex<HashMap<String, Vec<Value>>>>,
    select_files_calls: Arc<AtomicUsize>,
    deleted_ids: Arc<Mutex<Vec<String>>>,
    next_id: Arc<AtomicUsize>,
}

async fn spawn_reject_mock_rd(scenarios: Vec<(&str, Vec<Value>)>) -> RejectMockRd {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut map = HashMap::new();
    for (id, files) in scenarios {
        map.insert(id.to_owned(), files);
    }
    let state = RejectMockRd {
        base_url: format!("http://{addr}"),
        files_by_id: Arc::new(Mutex::new(map)),
        select_files_calls: Arc::new(AtomicUsize::new(0)),
        deleted_ids: Arc::new(Mutex::new(Vec::new())),
        next_id: Arc::new(AtomicUsize::new(0)),
    };

    let app = Router::new()
        .route(
            "/torrents/addMagnet",
            post(
                |State(st): State<RejectMockRd>, Form(form): Form<HashMap<String, String>>| async move {
                    let magnet = form.get("magnet").cloned().unwrap_or_default();
                    let id = if magnet.contains("11111111") {
                        "RD_MALWARE".to_owned()
                    } else if magnet.contains("22222222") {
                        "RD_ARCHIVE".to_owned()
                    } else if magnet.contains("33333333") {
                        "RD_SAMPLE".to_owned()
                    } else if magnet.contains("44444444") {
                        "RD_FAKE_PACK".to_owned()
                    } else {
                        let n = st.next_id.fetch_add(1, Ordering::SeqCst);
                        format!("RD_OTHER_{n}")
                    };
                    (
                        StatusCode::CREATED,
                        Json(json!({ "id": id, "uri": format!("{}/torrents/info/{id}", st.base_url) })),
                    )
                },
            ),
        )
        .route(
            "/torrents/info/{id}",
            get(
                |State(st): State<RejectMockRd>, AxumPath(id): AxumPath<String>| async move {
                    let files = st
                        .files_by_id
                        .lock()
                        .await
                        .get(&id)
                        .cloned()
                        .unwrap_or_default();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": id,
                            "filename": format!("{id}.release"),
                            "hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            "bytes": 1_000_000,
                            "status": "waiting_files_selection",
                            "progress": 0.0,
                            "files": files,
                            "links": [],
                        })),
                    )
                },
            ),
        )
        .route(
            "/torrents/selectFiles/{id}",
            post(|State(st): State<RejectMockRd>| async move {
                st.select_files_calls.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/torrents/delete/{id}",
            delete(
                |State(st): State<RejectMockRd>, AxumPath(id): AxumPath<String>| async move {
                    st.deleted_ids.lock().await.push(id);
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    state
}

async fn spawn_mock_qbit_recorder() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/api/v2/auth/login",
            post(|| async {
                let mut headers = HeaderMap::new();
                headers.insert("set-cookie", "SID=qbit-sid; Path=/".parse().unwrap());
                (StatusCode::OK, headers, "Ok.")
            }),
        )
        .route(
            "/api/v2/torrents/add",
            post({
                let rec = Arc::clone(&recorded);
                move || {
                    let rec = Arc::clone(&rec);
                    async move {
                        rec.lock().await.push("added".to_owned());
                        (StatusCode::OK, "Ok.")
                    }
                }
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), recorded)
}

#[tokio::test]
async fn real_debrid_orchestrator_rejects_invalid_payloads_before_select_files_and_never_reroutes()
{
    let dir = TempDir::new().unwrap();
    let rd_mock = spawn_reject_mock_rd(vec![
        (
            "RD_MALWARE",
            vec![
                json!({ "id": 1, "path": "/Movie.2025.1080p.mkv", "bytes": 1_200_000_000u64, "selected": 0 }),
                json!({ "id": 2, "path": "/CodecInstaller.exe", "bytes": 450_000, "selected": 0 }),
            ],
        ),
        (
            "RD_ARCHIVE",
            vec![
                json!({ "id": 1, "path": "/Sample/sample.mkv", "bytes": 15_000_000, "selected": 0 }),
                json!({ "id": 2, "path": "/Movie.2025.rar", "bytes": 1_400_000_000u64, "selected": 0 }),
            ],
        ),
        (
            "RD_SAMPLE",
            vec![
                json!({ "id": 1, "path": "/release.nfo", "bytes": 800, "selected": 0 }),
                json!({ "id": 2, "path": "/Movie.2025.trailer.mp4", "bytes": 25_000_000, "selected": 0 }),
            ],
        ),
        (
            "RD_FAKE_PACK",
            vec![
                json!({ "id": 1, "path": "/Show.S01E01.1080p.mkv", "bytes": 800_000_000, "selected": 0 }),
            ],
        ),
    ])
    .await;
    let (qbit_url, qbit_added) = spawn_mock_qbit_recorder().await;

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("rd-token", dir.path())
                .with_base_url(&rd_mock.base_url)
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

    let empty_select_err = rd.select_files("RD_MALWARE", &[]).await.unwrap_err();
    assert!(matches!(
        empty_select_err,
        DownloadFailureCause::InvalidPayload { .. }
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
            rd_mock
                .deleted_ids
                .lock()
                .await
                .contains(&expected_rd_id.to_owned()),
            "rejected RD torrent {expected_rd_id} must be deleted on RD"
        );
    }

    assert_eq!(
        rd_mock.select_files_calls.load(Ordering::SeqCst),
        0,
        "selectFiles must never be called for rejected payloads"
    );
    assert!(
        qbit_added.lock().await.is_empty(),
        "InvalidPayload must never reroute from Real-Debrid to BitTorrent"
    );
}

#[tokio::test]
async fn bittorrent_orchestrator_rejects_invalid_torrents_and_magnets_and_filters_samples() {
    let seeder_dir = TempDir::new().unwrap();
    let dl_dir = TempDir::new().unwrap();
    let (seeder, seeder_addr) = make_loopback_seeder(seeder_dir.path()).await;

    let malware_dir = seeder_dir.path().join("trap_release");
    tokio::fs::create_dir_all(&malware_dir).await.unwrap();
    tokio::fs::write(malware_dir.join("Movie.2025.lnk"), vec![0x11u8; 4096])
        .await
        .unwrap();
    let (malware_created, h_mal) = seeder
        .create_and_serve_torrent(
            &malware_dir,
            CreateTorrentOptions {
                name: Some("trap_release"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h_mal.wait_until_initialized().await.unwrap();
    let malware_bytes = malware_created.as_bytes().unwrap().to_vec();
    let malware_magnet = format!(
        "magnet:?xt=urn:btih:{}",
        malware_created.info_hash().as_string()
    );

    let archive_dir = seeder_dir.path().join("archive_release");
    tokio::fs::create_dir_all(&archive_dir).await.unwrap();
    tokio::fs::write(archive_dir.join("Show.S01.zip"), vec![0x50u8; 4096])
        .await
        .unwrap();
    let (archive_created, h_arch) = seeder
        .create_and_serve_torrent(
            &archive_dir,
            CreateTorrentOptions {
                name: Some("archive_release"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h_arch.wait_until_initialized().await.unwrap();
    let archive_bytes = archive_created.as_bytes().unwrap().to_vec();

    let sample_only_dir = seeder_dir.path().join("sample_only_release");
    tokio::fs::create_dir_all(sample_only_dir.join("Sample"))
        .await
        .unwrap();
    tokio::fs::write(
        sample_only_dir.join("Sample").join("Movie.sample.mkv"),
        vec![0x33u8; 16 * 1024],
    )
    .await
    .unwrap();
    tokio::fs::write(sample_only_dir.join("release.nfo"), b"nfo")
        .await
        .unwrap();
    let (sample_only_created, h_sample) = seeder
        .create_and_serve_torrent(
            &sample_only_dir,
            CreateTorrentOptions {
                name: Some("sample_only_release"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h_sample.wait_until_initialized().await.unwrap();
    let sample_only_bytes = sample_only_created.as_bytes().unwrap().to_vec();

    let single_ep = seeder_dir.path().join("FakePack.S01E01.mkv");
    tokio::fs::write(&single_ep, vec![0x22u8; 32 * 1024])
        .await
        .unwrap();
    let (single_created, h_single) = seeder
        .create_and_serve_torrent(
            &single_ep,
            CreateTorrentOptions {
                name: Some("FakePack.S01E01.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h_single.wait_until_initialized().await.unwrap();
    let single_bytes = single_created.as_bytes().unwrap().to_vec();
    let single_magnet = format!(
        "magnet:?xt=urn:btih:{}",
        single_created.info_hash().as_string()
    );

    let valid_pack_dir = seeder_dir.path().join("ValidPack");
    tokio::fs::create_dir_all(valid_pack_dir.join("Sample"))
        .await
        .unwrap();
    let ep1_bytes = vec![0xAAu8; 32 * 1024];
    let ep2_bytes = vec![0xBBu8; 32 * 1024];
    tokio::fs::write(valid_pack_dir.join("Show.S01E01.mkv"), &ep1_bytes)
        .await
        .unwrap();
    tokio::fs::write(valid_pack_dir.join("Show.S01E02.mkv"), &ep2_bytes)
        .await
        .unwrap();
    tokio::fs::write(
        valid_pack_dir.join("Sample").join("sample.mkv"),
        vec![0xCCu8; 16 * 1024],
    )
    .await
    .unwrap();
    tokio::fs::write(valid_pack_dir.join("info.nfo"), b"release nfo")
        .await
        .unwrap();
    let (pack_created, h_pack) = seeder
        .create_and_serve_torrent(
            &valid_pack_dir,
            CreateTorrentOptions {
                name: Some("ValidPack"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h_pack.wait_until_initialized().await.unwrap();
    let pack_bytes = pack_created.as_bytes().unwrap().to_vec();

    let bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(dl_dir.path())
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
    let store = Store::connect_memory().await.unwrap();
    let orch = DownloadOrchestrator::new(store, dl_dir.path()).with_bittorrent(Arc::clone(&bt));

    let rejected_specs = vec![
        StartDownloadSpec::new(
            "dl_bt_mal_bytes",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g1".to_owned(),
                title: "trap_release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(malware_bytes),
        StartDownloadSpec::new(
            "dl_bt_mal_magnet",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g2".to_owned(),
                title: "trap_release".to_owned(),
                magnet_uri: Some(malware_magnet),
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        ),
        StartDownloadSpec::new(
            "dl_bt_archive",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g3".to_owned(),
                title: "archive_release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(archive_bytes),
        StartDownloadSpec::new(
            "dl_bt_sample_only",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g3b".to_owned(),
                title: "sample_only_release".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(sample_only_bytes),
        StartDownloadSpec::new(
            "dl_bt_fake_pack_bytes",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g4".to_owned(),
                title: "FakePack".to_owned(),
                magnet_uri: None,
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_torrent_bytes(single_bytes)
        .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 3 }),
        StartDownloadSpec::new(
            "dl_bt_fake_pack_magnet",
            DownloadProtocol::BitTorrent,
            DownloadRequest {
                release_guid: "g5".to_owned(),
                title: "FakePack".to_owned(),
                magnet_uri: Some(single_magnet),
                torrent_url: None,
                info_hash: None,
                save_dir: None,
                sequential: false,
            },
        )
        .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 3 }),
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
    }

    assert!(
        bt.list().await.unwrap().is_empty(),
        "rejected torrents must never be added to librqbit"
    );
    let mut entries = tokio::fs::read_dir(dl_dir.path()).await.unwrap();
    assert!(
        entries.next_entry().await.unwrap().is_none(),
        "rejected torrents must never create files on disk"
    );

    let pack_out = dl_dir.path().join("valid_pack_out");
    let valid_snap = orch
        .start_download(
            StartDownloadSpec::new(
                "dl_bt_valid_pack",
                DownloadProtocol::BitTorrent,
                DownloadRequest {
                    release_guid: "g6".to_owned(),
                    title: "ValidPack".to_owned(),
                    magnet_uri: None,
                    torrent_url: None,
                    info_hash: Some(pack_created.info_hash().as_string()),
                    save_dir: Some(pack_out.to_string_lossy().into_owned()),
                    sequential: false,
                },
            )
            .with_torrent_bytes(pack_bytes)
            .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 2 }),
        )
        .await
        .unwrap();
    assert_eq!(valid_snap.state, OrchestratorState::Active);

    let handle = bt
        .get_handle(&pack_created.info_hash().as_string())
        .expect("valid pack active");
    let selected_names: Vec<String> = handle
        .with_metadata(|meta| {
            let selected = handle.only_files().unwrap_or_default();
            selected
                .into_iter()
                .map(|idx| {
                    meta.file_infos[idx]
                        .relative_filename
                        .to_string_lossy()
                        .into_owned()
                })
                .collect()
        })
        .unwrap();
    assert_eq!(selected_names.len(), 2);
    assert!(
        selected_names
            .iter()
            .any(|n| n.ends_with("Show.S01E01.mkv"))
    );
    assert!(
        selected_names
            .iter()
            .any(|n| n.ends_with("Show.S01E02.mkv"))
    );

    tokio::time::timeout(HANG_GUARD, handle.wait_until_completed())
        .await
        .expect("valid pack download timed out")
        .unwrap();
    let done = orch.poll_download("dl_bt_valid_pack").await.unwrap();
    assert_eq!(done.state, OrchestratorState::Completed);
    assert_eq!(done.total_bytes, (ep1_bytes.len() + ep2_bytes.len()) as u64);

    assert_eq!(
        tokio::fs::read(pack_out.join("Show.S01E01.mkv"))
            .await
            .unwrap(),
        ep1_bytes
    );
    assert_eq!(
        tokio::fs::read(pack_out.join("Show.S01E02.mkv"))
            .await
            .unwrap(),
        ep2_bytes
    );
    let sample_len = tokio::fs::metadata(pack_out.join("Sample").join("sample.mkv"))
        .await
        .map_or(0, |m| m.len());
    assert_eq!(
        sample_len, 0,
        "sample file must have zero downloaded bytes under only_files selection"
    );
    let nfo_len = tokio::fs::metadata(pack_out.join("info.nfo"))
        .await
        .map_or(0, |m| m.len());
    assert_eq!(
        nfo_len, 0,
        "non-video junk file must have zero downloaded bytes under only_files selection"
    );

    bt.shutdown_now();
    seeder.cancellation_token().cancel();
}
