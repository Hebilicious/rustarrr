use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use bytes::Bytes;
use librqbit::{CreateTorrentOptions, ListenerMode, ListenerOptions, Session, SessionOptions};
use rustarrr_download::{
    BitTorrentClient, BitTorrentConfig, PlayEntryRecord, PlaysCacheManager,
    SeedingEnforcementResult, SeedingPolicy,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

const HANG_GUARD: Duration = Duration::from_secs(15);

const GATE_HOLD: u8 = 0;
const GATE_HEAD_BUDGET: u8 = 1;
const GATE_UNLIMITED: u8 = 2;

struct LoopbackByteGate {
    mode: AtomicU8,
    head_budget_bytes: usize,
    notify: Notify,
}

impl LoopbackByteGate {
    fn new(head_budget_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            mode: AtomicU8::new(GATE_HOLD),
            head_budget_bytes,
            notify: Notify::new(),
        })
    }

    fn set_mode(&self, next: u8) {
        self.mode.store(next, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    async fn wait_for_at_least(&self, required: u8) {
        loop {
            let notified = self.notify.notified();
            if self.mode.load(Ordering::SeqCst) >= required {
                return;
            }
            notified.await;
        }
    }
}

async fn spawn_gated_loopback_proxy(
    upstream: SocketAddr,
    gate: Arc<LoopbackByteGate>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let gate_c = Arc::clone(&gate);
            tokio::spawn(async move {
                let Ok(server) = TcpStream::connect(upstream).await else {
                    return;
                };
                let (mut c_read, mut c_write) = client.into_split();
                let (mut s_read, mut s_write) = server.into_split();

                let gate_up = Arc::clone(&gate_c);
                let up_task = tokio::spawn(async move {
                    gate_up.wait_for_at_least(GATE_HEAD_BUDGET).await;
                    let _ = tokio::io::copy(&mut c_read, &mut s_write).await;
                });

                let down_task = tokio::spawn(async move {
                    gate_c.wait_for_at_least(GATE_HEAD_BUDGET).await;
                    let mut forwarded = 0usize;
                    let mut buf = [0u8; 4096];
                    loop {
                        let mode = gate_c.mode.load(Ordering::SeqCst);
                        let max_read = if mode == GATE_HEAD_BUDGET {
                            if forwarded >= gate_c.head_budget_bytes {
                                gate_c.wait_for_at_least(GATE_UNLIMITED).await;
                                buf.len()
                            } else {
                                (gate_c.head_budget_bytes - forwarded).min(buf.len())
                            }
                        } else {
                            buf.len()
                        };
                        match s_read.read(&mut buf[..max_read]).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if c_write.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                                forwarded += n;
                            }
                        }
                    }
                });

                let _ = tokio::join!(up_task, down_task);
            });
        }
    });

    addr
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
        .expect("start loopback seeder session");
    let listen_addr = session.listen_addr().expect("seeder listen addr");
    (session, listen_addr)
}

async fn wait_for_condition<F, Fut>(mut check: F, context: &str)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(HANG_GUARD, async {
        loop {
            if check().await {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for condition: {context}"));
}

#[tokio::test]
async fn librqbit_loopback_stream_priority_raii_drop_ratio_zero_and_plays_cache_eviction() {
    let seeder_dir = TempDir::new().unwrap();
    let plays_dir = TempDir::new().unwrap();
    let outside_dir = TempDir::new().unwrap();

    let play1_payload: Vec<u8> = (0..(256 * 1024))
        .map(|i| ((i * 31 + 17) % 251) as u8)
        .collect();
    let play2_payload: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 19 + 5) % 233) as u8)
        .collect();
    let bg_payload: Vec<u8> = (0..(64 * 1024))
        .map(|i| ((i * 13 + 7) % 241) as u8)
        .collect();
    let outside_torrent_payload: Vec<u8> = (0..(32 * 1024))
        .map(|i| ((i * 7 + 11) % 229) as u8)
        .collect();

    let play1_src = seeder_dir.path().join("Episode.01.mkv");
    let play2_src = seeder_dir.path().join("Episode.02.mkv");
    let bg_src = seeder_dir.path().join("Background.Episode.03.mkv");
    let outside_src = seeder_dir.path().join("External.Library.File.mkv");
    tokio::fs::write(&play1_src, &play1_payload).await.unwrap();
    tokio::fs::write(&play2_src, &play2_payload).await.unwrap();
    tokio::fs::write(&bg_src, &bg_payload).await.unwrap();
    tokio::fs::write(&outside_src, &outside_torrent_payload)
        .await
        .unwrap();

    let (seeder, seeder_addr) = make_loopback_seeder(seeder_dir.path()).await;
    let byte_gate = LoopbackByteGate::new(64 * 1024);
    let gated_proxy_addr = spawn_gated_loopback_proxy(seeder_addr, Arc::clone(&byte_gate)).await;

    let (play1_created, h1) = seeder
        .create_and_serve_torrent(
            &play1_src,
            CreateTorrentOptions {
                name: Some("Episode.01.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h1.wait_until_initialized().await.unwrap();
    let play1_bytes = play1_created.as_bytes().unwrap();

    let (play2_created, h2) = seeder
        .create_and_serve_torrent(
            &play2_src,
            CreateTorrentOptions {
                name: Some("Episode.02.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h2.wait_until_initialized().await.unwrap();
    let play2_bytes = play2_created.as_bytes().unwrap();

    let (bg_created, h3) = seeder
        .create_and_serve_torrent(
            &bg_src,
            CreateTorrentOptions {
                name: Some("Background.Episode.03.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h3.wait_until_initialized().await.unwrap();
    let bg_bytes = bg_created.as_bytes().unwrap();

    let (ext_created, h4) = seeder
        .create_and_serve_torrent(
            &outside_src,
            CreateTorrentOptions {
                name: Some("External.Library.File.mkv"),
                trackers: vec![],
                piece_length: Some(16 * 1024),
            },
        )
        .await
        .unwrap();
    h4.wait_until_initialized().await.unwrap();
    let ext_bytes = ext_created.as_bytes().unwrap();

    let bt = Arc::new(
        BitTorrentClient::new(
            BitTorrentConfig::new(plays_dir.path())
                .with_listen_addr(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
                .with_disable_dht(true)
                .with_disable_trackers(true)
                .with_disable_lsd(true)
                .with_seeding_policy(SeedingPolicy::MoveAndRemoveAtZero)
                .with_initial_peers(vec![gated_proxy_addr]),
        )
        .await
        .unwrap(),
    );

    let play1_item = bt
        .submit_torrent_bytes(Bytes::from(play1_bytes.to_vec()), None, None)
        .await
        .unwrap();
    let play2_item = bt
        .submit_torrent_bytes(Bytes::from(play2_bytes.to_vec()), None, None)
        .await
        .unwrap();
    let bg_item = bt
        .submit_torrent_bytes(Bytes::from(bg_bytes.to_vec()), None, None)
        .await
        .unwrap();

    let plays_cache =
        PlaysCacheManager::new(plays_dir.path(), Arc::clone(&bt), Some(10_000)).unwrap();

    plays_cache
        .register_entry(PlayEntryRecord {
            id: "play-1".to_owned(),
            torrent_id: Some(play1_item.id.clone()),
            file_path: plays_dir.path().join("Episode.01.mkv"),
            size_bytes: play1_payload.len() as u64,
            last_watched_at: 500,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();
    plays_cache
        .register_entry(PlayEntryRecord {
            id: "play-2".to_owned(),
            torrent_id: Some(play2_item.id.clone()),
            file_path: plays_dir.path().join("Episode.02.mkv"),
            size_bytes: play2_payload.len() as u64,
            last_watched_at: 510,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();

    let mut session1_a =
        tokio::time::timeout(HANG_GUARD, plays_cache.begin_playback("play-1", 0, 1_000))
            .await
            .expect("begin_playback 1a timed out")
            .unwrap();

    byte_gate.set_mode(GATE_HEAD_BUDGET);

    let mut head = vec![0u8; 16 * 1024];
    tokio::time::timeout(HANG_GUARD, session1_a.stream_mut().read_exact(&mut head))
        .await
        .expect("sequential head read timed out")
        .unwrap();
    assert_eq!(&head[..], &play1_payload[..16 * 1024]);

    let mid_stream_snap = bt.inspect_torrent(&play1_item.id).await.unwrap();
    assert!(
        !mid_stream_snap.finished
            && mid_stream_snap.item.downloaded_bytes < play1_payload.len() as u64,
        "sequential FileStream must deliver head pieces while tail pieces are deterministically gated"
    );

    byte_gate.set_mode(GATE_UNLIMITED);

    let session1_b =
        tokio::time::timeout(HANG_GUARD, plays_cache.begin_playback("play-1", 0, 1_001))
            .await
            .expect("overlapping begin_playback 1b timed out")
            .unwrap();

    let mut session2 =
        tokio::time::timeout(HANG_GUARD, plays_cache.begin_playback("play-2", 0, 1_002))
            .await
            .expect("begin_playback 2 timed out")
            .unwrap();

    let play1_snap = bt.inspect_torrent(&play1_item.id).await.unwrap();
    assert!(
        !play1_snap.paused,
        "starting a second play must never pause an already active play"
    );
    let bg_snap = bt.inspect_torrent(&bg_item.id).await.unwrap();
    assert!(
        bg_snap.paused,
        "background torrent must stay paused while play streams are active"
    );

    session1_a
        .stream_mut()
        .seek(std::io::SeekFrom::Start(0))
        .await
        .unwrap();
    let mut full1 = Vec::with_capacity(play1_payload.len());
    tokio::time::timeout(HANG_GUARD, session1_a.stream_mut().read_to_end(&mut full1))
        .await
        .expect("full sequential stream read timed out")
        .unwrap();
    assert_eq!(full1, play1_payload);

    let mut full2 = Vec::with_capacity(play2_payload.len());
    tokio::time::timeout(HANG_GUARD, session2.stream_mut().read_to_end(&mut full2))
        .await
        .expect("second stream read timed out")
        .unwrap();
    assert_eq!(full2, play2_payload);

    plays_cache.end_playback("play-1").await.unwrap();
    assert!(
        plays_cache
            .active_play_ids()
            .await
            .contains(&"play-1".to_owned()),
        "end_playback must never steal a live ActivePlayGuard session count"
    );

    session1_a.finish().await;
    assert!(
        plays_cache
            .active_play_ids()
            .await
            .contains(&"play-1".to_owned()),
        "play-1 must remain active while overlapping session1_b is still open"
    );

    session2.finish().await;
    assert_eq!(
        plays_cache.paused_background_torrents().await,
        vec![bg_item.id.clone()],
        "background torrent stays paused until overlapping session1_b drops"
    );
    let cap_while_active = plays_cache.enforce_cap().await.unwrap();
    assert!(
        !cap_while_active
            .plan
            .evict_ids
            .contains(&"play-1".to_owned()),
        "overlapping refcounted session must keep play-1 protected from eviction"
    );

    drop(session1_b);
    wait_for_condition(
        || async { plays_cache.paused_background_torrents().await.is_empty() },
        "RAII drop of last PlayStreamSession should resume paused background torrents",
    )
    .await;

    let session_m =
        tokio::time::timeout(HANG_GUARD, plays_cache.begin_playback("play-2", 0, 1_004))
            .await
            .expect("begin_playback for manual-active test timed out")
            .unwrap();
    let manual_active_path = plays_dir.path().join("manual-active-flag.mkv");
    tokio::fs::write(&manual_active_path, vec![0x33; 1_000])
        .await
        .unwrap();
    plays_cache
        .register_entry(PlayEntryRecord {
            id: "manual-active".to_owned(),
            torrent_id: None,
            file_path: manual_active_path.clone(),
            size_bytes: 1_000,
            last_watched_at: 1_005,
            kept: false,
            actively_playing: true,
        })
        .await
        .unwrap();

    session_m.finish().await;
    assert!(
        plays_cache
            .paused_background_torrents()
            .await
            .contains(&bg_item.id),
        "background torrent stays paused while manual-active registration is still active"
    );

    plays_cache
        .register_entry(PlayEntryRecord {
            id: "manual-active".to_owned(),
            torrent_id: None,
            file_path: manual_active_path,
            size_bytes: 1_000,
            last_watched_at: 1_006,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();
    assert!(
        plays_cache.paused_background_torrents().await.is_empty(),
        "clearing the last active registration via register_entry must resume paused background torrents"
    );

    let play1_handle = bt.get_handle(&play1_item.id).unwrap();
    tokio::time::timeout(HANG_GUARD, play1_handle.wait_until_completed())
        .await
        .expect("wait_until_completed timed out")
        .unwrap();

    let ratio_res = bt
        .enforce_seeding_policy(&play1_item.id, SeedingPolicy::MoveAndRemoveAtZero)
        .await
        .unwrap();
    assert!(matches!(
        ratio_res,
        SeedingEnforcementResult::RemovedForMove { .. }
    ));
    assert!(bt.get_handle(&play1_item.id).is_none());
    assert_eq!(
        tokio::fs::read(plays_dir.path().join("Episode.01.mkv"))
            .await
            .unwrap(),
        play1_payload
    );

    let cache_dir = TempDir::new().unwrap();
    let eviction_mgr =
        PlaysCacheManager::new(cache_dir.path(), Arc::clone(&bt), Some(10_000)).unwrap();

    let dup_reg_path = cache_dir.path().join("dup-registered-active.mkv");
    tokio::fs::write(&dup_reg_path, vec![0x11; 1_000])
        .await
        .unwrap();
    for _ in 0..2 {
        eviction_mgr
            .register_entry(PlayEntryRecord {
                id: "dup-registered-active".to_owned(),
                torrent_id: None,
                file_path: dup_reg_path.clone(),
                size_bytes: 1_000,
                last_watched_at: 5,
                kept: false,
                actively_playing: true,
            })
            .await
            .unwrap();
    }
    eviction_mgr
        .end_playback("dup-registered-active")
        .await
        .unwrap();
    assert!(
        !eviction_mgr
            .active_play_ids()
            .await
            .contains(&"dup-registered-active".to_owned()),
        "re-registering an actively_playing entry twice must not leak phantom session refcounts"
    );

    let nested_dir = cache_dir.path().join("season-folder");
    let pending_disc_dir = nested_dir.join("pending-disc");
    tokio::fs::create_dir_all(&pending_disc_dir).await.unwrap();
    let nested_retained_file = nested_dir.join("kept-episode.mkv");
    let nested_evictable_sibling = nested_dir.join("evictable-sibling.mkv");
    let pending_retained_file = pending_disc_dir.join("pending-episode.mkv");
    tokio::fs::write(&nested_retained_file, vec![0x22; 2_000])
        .await
        .unwrap();
    tokio::fs::write(&nested_evictable_sibling, vec![0x44; 2_000])
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "evictable-parent-dir".to_owned(),
            torrent_id: None,
            file_path: nested_dir.clone(),
            size_bytes: 4_000,
            last_watched_at: 8,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "kept-child-file".to_owned(),
            torrent_id: None,
            file_path: nested_retained_file.clone(),
            size_bytes: 2_000,
            last_watched_at: 9,
            kept: true,
            actively_playing: false,
        })
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "kept-pending-child-file".to_owned(),
            torrent_id: None,
            file_path: pending_retained_file,
            size_bytes: 1_000,
            last_watched_at: 9,
            kept: true,
            actively_playing: false,
        })
        .await
        .unwrap();

    let ext_out_str = outside_dir.path().to_string_lossy().into_owned();
    let ext_item = bt
        .submit_torrent_bytes(
            Bytes::from(ext_bytes.to_vec()),
            Some(ext_out_str.as_str()),
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(
        HANG_GUARD,
        bt.get_handle(&ext_item.id).unwrap().wait_until_completed(),
    )
    .await
    .expect("external torrent download timed out")
    .unwrap();
    let ext_downloaded_file = outside_dir.path().join("External.Library.File.mkv");
    assert!(ext_downloaded_file.exists());

    let local_marker = cache_dir.path().join("ext-linked-play.mkv");
    tokio::fs::write(&local_marker, vec![0xBB; 6_000])
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "ext-linked-play".to_owned(),
            torrent_id: Some(ext_item.id.clone()),
            file_path: local_marker.clone(),
            size_bytes: 6_000,
            last_watched_at: 10,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();

    let outside_file = outside_dir.path().join("do-not-delete.mkv");
    tokio::fs::write(&outside_file, b"precious-media-outside-plays-dir")
        .await
        .unwrap();

    assert!(
        eviction_mgr
            .register_entry(PlayEntryRecord {
                id: "outside-abs".to_owned(),
                torrent_id: None,
                file_path: outside_file.clone(),
                size_bytes: 5_000,
                last_watched_at: 1,
                kept: false,
                actively_playing: false,
            })
            .await
            .is_err()
    );
    assert!(
        eviction_mgr
            .register_entry(PlayEntryRecord {
                id: "outside-traversal".to_owned(),
                torrent_id: None,
                file_path: cache_dir.path().join("../escape.mkv"),
                size_bytes: 5_000,
                last_watched_at: 2,
                kept: false,
                actively_playing: false,
            })
            .await
            .is_err()
    );

    #[cfg(unix)]
    {
        let symlink_path = cache_dir.path().join("symlink-escape.mkv");
        std::os::unix::fs::symlink(&outside_file, &symlink_path).unwrap();
        assert!(
            eviction_mgr
                .register_entry(PlayEntryRecord {
                    id: "outside-symlink".to_owned(),
                    torrent_id: None,
                    file_path: symlink_path,
                    size_bytes: 5_000,
                    last_watched_at: 3,
                    kept: false,
                    actively_playing: false,
                })
                .await
                .is_err()
        );
    }

    let shared_path = cache_dir.path().join("shared-kept-file.mkv");
    tokio::fs::write(&shared_path, vec![0xCC; 4_000])
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "shared-evictable".to_owned(),
            torrent_id: None,
            file_path: shared_path.clone(),
            size_bytes: 4_000,
            last_watched_at: 20,
            kept: false,
            actively_playing: false,
        })
        .await
        .unwrap();
    eviction_mgr
        .register_entry(PlayEntryRecord {
            id: "shared-kept".to_owned(),
            torrent_id: None,
            file_path: shared_path.clone(),
            size_bytes: 4_000,
            last_watched_at: 30,
            kept: true,
            actively_playing: false,
        })
        .await
        .unwrap();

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
            .await
            .unwrap();
    }

    eviction_mgr
        .set_kept("oldest-evictable", true)
        .await
        .unwrap();
    let keep_outcome = eviction_mgr.enforce_cap().await.unwrap();
    assert!(
        !keep_outcome
            .plan
            .evict_ids
            .contains(&"oldest-evictable".to_owned())
    );
    assert!(
        keep_outcome
            .plan
            .evict_ids
            .contains(&"dup-registered-active".to_owned())
    );
    assert!(!dup_reg_path.exists());
    assert!(
        keep_outcome
            .plan
            .evict_ids
            .contains(&"evictable-parent-dir".to_owned())
    );
    assert!(
        nested_retained_file.exists(),
        "evicting a parent directory containing a retained child file must NEVER delete the retained file"
    );
    assert!(
        pending_disc_dir.exists(),
        "evicting a parent directory must preserve an empty ancestor directory of a pending retained file"
    );
    assert!(
        !nested_evictable_sibling.exists(),
        "evicting a parent directory with a retained child must still delete eligible sibling files"
    );
    assert!(bt.get_handle(&ext_item.id).is_none());
    assert!(
        ext_downloaded_file.exists(),
        "detaching torrent during plays eviction must NEVER delete torrent files outside plays_dir"
    );
    assert!(
        shared_path.exists(),
        "evicting an entry sharing a path with a retained entry must NEVER delete that file"
    );
    assert!(!local_marker.exists());
    assert!(cache_dir.path().join("oldest-evictable.mkv").exists());
    assert!(
        !cache_dir
            .path()
            .join("second-oldest-evictable.mkv")
            .exists()
    );

    eviction_mgr
        .set_kept("oldest-evictable", false)
        .await
        .unwrap();
    let second_outcome = eviction_mgr.enforce_cap().await.unwrap();
    assert_eq!(
        second_outcome.plan.evict_ids,
        vec!["oldest-evictable".to_owned()]
    );
    assert!(!cache_dir.path().join("oldest-evictable.mkv").exists());
    assert!(cache_dir.path().join("kept-old-title.mkv").exists());
    assert!(cache_dir.path().join("actively-playing-title.mkv").exists());
    assert!(cache_dir.path().join("last-watched-title.mkv").exists());
    assert!(outside_file.exists());

    bt.shutdown_now();
    seeder.cancellation_token().cancel();
}

#[tokio::test]
async fn submit_magnet_respects_magnet_resolve_timeout() {
    let dir = TempDir::new().unwrap();
    let stalled_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stalled_addr = stalled_listener.local_addr().unwrap();
    let stalled_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = stalled_listener.accept().await {
            held.push(stream);
        }
    });

    let bt = BitTorrentClient::new(
        BitTorrentConfig::new(dir.path())
            .with_disable_dht(true)
            .with_disable_trackers(true)
            .with_disable_lsd(true)
            .with_initial_peers(vec![stalled_addr])
            .with_magnet_resolve_timeout(Duration::from_millis(200)),
    )
    .await
    .unwrap();

    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=TimeoutCheck";
    let err = tokio::time::timeout(Duration::from_secs(5), bt.submit_magnet(magnet, None, None))
        .await
        .expect("submit_magnet must bound metadata wait instead of hanging")
        .expect_err("stalled peer must time out cleanly");
    assert!(
        err.to_string().contains("timed out"),
        "expected timeout error, got: {err}"
    );

    stalled_task.abort();
    bt.shutdown_now();
}
