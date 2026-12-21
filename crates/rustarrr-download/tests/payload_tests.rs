use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use proptest::prelude::*;
use rustarrr_domain::{DownloadClient, DownloadProtocol, DownloadRequest};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES, DownloadFailureCause,
    DownloadOrchestrator, OrchestratorState, PayloadExpectation, PayloadRejection, RdTorrentFile,
    SeedingPolicy, StartDownloadSpec, TorrentFileEntry, inspect_torrent_bytes,
    inspect_torrent_files, select_video_file_ids,
};
use rustarrr_store::Store;
use tempfile::TempDir;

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
                prop_assert_eq!(res.unwrap(), expected_playable_ids);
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

#[test]
fn inspect_torrent_bytes_rejects_malformed_bencode() {
    assert!(matches!(
        inspect_torrent_bytes(
            b"not-valid-bencode",
            PayloadExpectation::AnyVideo,
            DEFAULT_MIN_LARGE_PACK_VIDEO_BYTES,
        ),
        Err(PayloadRejection::MalformedTorrent { .. })
    ));
}

async fn make_loopback_seeder(dir: &Path) -> (Arc<Session>, SocketAddr) {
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

async fn serve_fixture(seeder: &Arc<Session>, path: &Path, name: &str) -> (Vec<u8>, String) {
    let (created, handle) = seeder
        .create_and_serve_torrent(
            path,
            CreateTorrentOptions {
                name: Some(name),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    handle.wait_until_initialized().await.unwrap();
    (
        created.as_bytes().unwrap().to_vec(),
        created.info_hash().as_string(),
    )
}

fn bt_request(
    guid: &str,
    title: &str,
    magnet_uri: Option<String>,
    info_hash: Option<String>,
    save_dir: Option<String>,
) -> DownloadRequest {
    DownloadRequest {
        release_guid: guid.to_owned(),
        title: title.to_owned(),
        magnet_uri,
        torrent_url: None,
        info_hash,
        save_dir,
        sequential: false,
    }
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
    let (malware_bytes, malware_hash) = serve_fixture(&seeder, &malware_dir, "trap_release").await;

    let archive_dir = seeder_dir.path().join("archive_release");
    tokio::fs::create_dir_all(&archive_dir).await.unwrap();
    tokio::fs::write(archive_dir.join("Show.S01.zip"), vec![0x50u8; 4096])
        .await
        .unwrap();
    let (archive_bytes, _) = serve_fixture(&seeder, &archive_dir, "archive_release").await;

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
    let (sample_only_bytes, _) =
        serve_fixture(&seeder, &sample_only_dir, "sample_only_release").await;

    let single_ep = seeder_dir.path().join("FakePack.S01E01.mkv");
    tokio::fs::write(&single_ep, vec![0x22u8; 32 * 1024])
        .await
        .unwrap();
    let (single_bytes, single_hash) =
        serve_fixture(&seeder, &single_ep, "FakePack.S01E01.mkv").await;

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
    let (pack_bytes, pack_hash) = serve_fixture(&seeder, &valid_pack_dir, "ValidPack").await;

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
            bt_request("g1", "trap_release", None, None, None),
        )
        .with_torrent_bytes(malware_bytes),
        StartDownloadSpec::new(
            "dl_bt_mal_magnet",
            DownloadProtocol::BitTorrent,
            bt_request(
                "g2",
                "trap_release",
                Some(format!("magnet:?xt=urn:btih:{malware_hash}")),
                None,
                None,
            ),
        ),
        StartDownloadSpec::new(
            "dl_bt_archive",
            DownloadProtocol::BitTorrent,
            bt_request("g3", "archive_release", None, None, None),
        )
        .with_torrent_bytes(archive_bytes),
        StartDownloadSpec::new(
            "dl_bt_sample_only",
            DownloadProtocol::BitTorrent,
            bt_request("g3b", "sample_only_release", None, None, None),
        )
        .with_torrent_bytes(sample_only_bytes),
        StartDownloadSpec::new(
            "dl_bt_fake_pack_bytes",
            DownloadProtocol::BitTorrent,
            bt_request("g4", "FakePack", None, None, None),
        )
        .with_torrent_bytes(single_bytes)
        .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 3 }),
        StartDownloadSpec::new(
            "dl_bt_fake_pack_magnet",
            DownloadProtocol::BitTorrent,
            bt_request(
                "g5",
                "FakePack",
                Some(format!("magnet:?xt=urn:btih:{single_hash}")),
                None,
                None,
            ),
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
                bt_request(
                    "g6",
                    "ValidPack",
                    None,
                    Some(pack_hash.clone()),
                    Some(pack_out.to_string_lossy().into_owned()),
                ),
            )
            .with_torrent_bytes(pack_bytes)
            .with_payload_expectation(PayloadExpectation::SeasonPack { min_episodes: 2 }),
        )
        .await
        .unwrap();
    assert_eq!(valid_snap.state, OrchestratorState::Active);

    let handle = bt.get_handle(&pack_hash).expect("valid pack active");
    let selected_names: Vec<String> = handle
        .with_metadata(|meta| {
            handle
                .only_files()
                .unwrap_or_default()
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
