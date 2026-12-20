use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, PlayEntryRecord, PlaysCacheManager,
    SeedingEnforcementResult, SeedingPolicy,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const HANG_GUARD: Duration = Duration::from_secs(15);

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
        .expect("start loopback seeder session");
    let listen_addr = session.listen_addr().expect("seeder listen addr");
    (session, listen_addr)
}

#[tokio::test]
async fn librqbit_loopback_stream_priority_ratio_zero_and_plays_cache_eviction() {
    let seeder_dir = TempDir::new().unwrap();
    let leecher_dir = TempDir::new().unwrap();
    let plays_dir = TempDir::new().unwrap();

    let play_payload: Vec<u8> = (0..(128 * 1024))
        .map(|i| ((i * 31 + 17) % 251) as u8)
        .collect();
    let bg_payload: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 13 + 7) % 241) as u8)
        .collect();

    let play_src = seeder_dir.path().join("Episode.01.mkv");
    let bg_src = seeder_dir.path().join("Background.Episode.02.mkv");
    tokio::fs::write(&play_src, &play_payload).await.unwrap();
    tokio::fs::write(&bg_src, &bg_payload).await.unwrap();

    let (seeder, seeder_addr) = make_loopback_seeder(seeder_dir.path()).await;

    let (play_created, play_seeder_handle) = seeder
        .create_and_serve_torrent(
            &play_src,
            CreateTorrentOptions {
                name: Some("Episode.01.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    play_seeder_handle.wait_until_initialized().await.unwrap();
    let play_torrent_bytes = play_created.as_bytes().unwrap();

    let (bg_created, bg_seeder_handle) = seeder
        .create_and_serve_torrent(
            &bg_src,
            CreateTorrentOptions {
                name: Some("Background.Episode.02.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    bg_seeder_handle.wait_until_initialized().await.unwrap();
    let bg_torrent_bytes = bg_created.as_bytes().unwrap();

    let bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(leecher_dir.path())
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

    let play_item = bt
        .submit_torrent_bytes(Bytes::from(play_torrent_bytes.to_vec()), None, None)
        .await
        .unwrap();
    let bg_item = bt
        .submit_torrent_bytes(Bytes::from(bg_torrent_bytes.to_vec()), None, None)
        .await
        .unwrap();

    let plays_cache =
        PlaysCacheManager::new(plays_dir.path(), Arc::clone(&bt), Some(10_000)).unwrap();

    plays_cache
        .register_entry(PlayEntryRecord {
            id: "play-live".to_owned(),
            torrent_id: Some(play_item.id.clone()),
            file_path: leecher_dir.path().join("Episode.01.mkv"),
            size_bytes: play_payload.len() as u64,
            last_watched_at: 500,
            kept: false,
            actively_playing: false,
        })
        .await;

    let mut session = tokio::time::timeout(
        HANG_GUARD,
        plays_cache.begin_playback("play-live", 0, 1_000),
    )
    .await
    .expect("begin_playback timed out")
    .unwrap();

    let paused_bg = plays_cache.paused_background_torrents().await;
    assert_eq!(paused_bg, vec![bg_item.id.clone()]);
    let bg_snap = bt.inspect_torrent(&bg_item.id).await.unwrap();
    assert!(
        bg_snap.paused,
        "background download must be paused while play stream is active"
    );

    let mut streamed = Vec::with_capacity(play_payload.len());
    tokio::time::timeout(HANG_GUARD, session.stream_mut().read_to_end(&mut streamed))
        .await
        .expect("sequential stream read timed out")
        .unwrap();
    assert_eq!(streamed, play_payload);

    session
        .stream_mut()
        .seek(std::io::SeekFrom::Start(32 * 1024))
        .await
        .unwrap();
    let mut slice = vec![0u8; 4096];
    session.stream_mut().read_exact(&mut slice).await.unwrap();
    assert_eq!(&slice[..], &play_payload[32 * 1024..36 * 1024]);
    drop(session);

    plays_cache.end_playback("play-live").await.unwrap();
    assert!(plays_cache.paused_background_torrents().await.is_empty());

    let play_handle = bt.get_handle(&play_item.id).unwrap();
    tokio::time::timeout(HANG_GUARD, play_handle.wait_until_completed())
        .await
        .expect("wait_until_completed timed out")
        .unwrap();

    let ratio_res = bt
        .enforce_seeding_policy(&play_item.id, SeedingPolicy::MoveAndRemoveAtZero)
        .await
        .unwrap();
    assert!(matches!(
        ratio_res,
        SeedingEnforcementResult::RemovedForMove { .. }
    ));
    assert!(
        bt.get_handle(&play_item.id).is_none(),
        "ratio-0 torrent must be removed from session after completion"
    );
    let completed_file = leecher_dir.path().join("Episode.01.mkv");
    assert_eq!(
        tokio::fs::read(&completed_file).await.unwrap(),
        play_payload
    );

    let cache_dir = TempDir::new().unwrap();
    let eviction_mgr =
        PlaysCacheManager::new(cache_dir.path(), Arc::clone(&bt), Some(10_000)).unwrap();

    let files = [
        ("oldest-evictable", 4_000u64, 100i64, false, false),
        ("second-oldest-evictable", 4_000u64, 200i64, false, false),
        ("kept-old-title", 4_000u64, 50i64, true, false),
        ("actively-playing-title", 4_000u64, 60i64, false, true),
        ("last-watched-title", 4_000u64, 900i64, false, false),
    ];

    for (id, size, watched_at, kept, actively_playing) in files {
        let path = cache_dir.path().join(format!("{id}.mkv"));
        tokio::fs::write(&path, vec![0xAA; size as usize])
            .await
            .unwrap();
        eviction_mgr
            .register_entry(PlayEntryRecord {
                id: id.to_owned(),
                torrent_id: None,
                file_path: path,
                size_bytes: size,
                last_watched_at: watched_at,
                kept,
                actively_playing,
            })
            .await;
    }

    let outcome = eviction_mgr.enforce_cap().await.unwrap();
    assert_eq!(
        outcome.plan.evict_ids,
        vec![
            "oldest-evictable".to_owned(),
            "second-oldest-evictable".to_owned()
        ]
    );
    assert_eq!(outcome.plan.freed_bytes, 8_000);
    assert!(outcome.plan.over_cap_after_eviction);

    assert!(!cache_dir.path().join("oldest-evictable.mkv").exists());
    assert!(
        !cache_dir
            .path()
            .join("second-oldest-evictable.mkv")
            .exists()
    );
    assert!(cache_dir.path().join("kept-old-title.mkv").exists());
    assert!(cache_dir.path().join("actively-playing-title.mkv").exists());
    assert!(cache_dir.path().join("last-watched-title.mkv").exists());

    bt.shutdown_now();
    seeder.cancellation_token().cancel();
}
