mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use acid_cat_core::{Outcome, Session, SubscribeOptions};
use chrono::Utc;
use futures::StreamExt;
use rustarrr::bus::subscribe_filtered;
use rustarrr::schema::{
    DownloadCancelFailure, DownloadCancelInput, DownloadGrabInput, DownloadMagnetInput,
    DownloadProtocol, DownloadState, EpisodeAiredPayload, LibraryAddInput, LibraryImportInput,
    LibraryStatusInput, MediaKind, ProfileSetInput, SubtitleGetInput,
};
use rustarrr::surfaces::{TARGET_API, TARGET_CLI};
use rustarrr::{AppContext, DomainEvent, StoreEventBus, build_app};
use rustarrr_domain::{
    DownloadItem as DomainDownloadItem, DownloadProtocol as DomainProtocol,
    DownloadRequest as DomainDownloadRequest, DownloadState as DomainDownloadState,
};
use rustarrr_import::ImportRoots;
use rustarrr_store::{DownloadCheckpoint, Store};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use support::{MockSubtitleProvider, attach_mock_downloads, build_test_mkv, seed_fixture_store};

const HANG_GUARD: Duration = Duration::from_secs(10);

async fn download_state(ctx: &AppContext, download_id: &str) -> Option<DownloadState> {
    ctx.store()
        .get_download(download_id)
        .await
        .ok()
        .flatten()
        .map(|dl| rustarrr::engines::from_domain_download_state(dl.state))
}

#[tokio::test]
async fn subtitle_get_is_idempotent_and_emits_library_ready_only_on_false_to_true() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    let cache_dir = tmp.path().join("sub-cache");
    std::fs::create_dir_all(&lib_root).expect("lib root");
    std::fs::create_dir_all(&dl_root).expect("dl root");
    let src_mkv = dl_root.join("bilingual.mkv");
    std::fs::write(&src_mkv, build_test_mkv()).expect("write mkv");

    let app = build_app().expect("build app");
    let context = Arc::new(
        AppContext::in_memory()
            .await
            .expect("in-memory context")
            .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root]))
            .with_subtitle_providers(vec![Arc::new(MockSubtitleProvider)])
            .with_subtitle_cache_dir(cache_dir),
    );

    context
        .profile_set(ProfileSetInput {
            profile_id: "bilingual".to_owned(),
            name: "Bilingual".to_owned(),
            cutoff: "web_dl_1080p".to_owned(),
            upgrade_allowed: true,
            min_custom_format_score: 0,
            wanted_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
        })
        .await
        .expect("set bilingual profile");
    context
        .library_add(LibraryAddInput {
            title_id: "title-bi".to_owned(),
            kind: MediaKind::Movie,
            name: "Bilingual Film".to_owned(),
            year: Some(2025),
            profile_id: Some("bilingual".to_owned()),
            seasons: None,
            monitored: Some(true),
            search_now: Some(false),
        })
        .await
        .expect("add title");
    let imported = context
        .library_import(LibraryImportInput {
            title_id: "title-bi".to_owned(),
            source_path: src_mkv.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: None,
        })
        .await
        .expect("import media file");

    let initial_status = context
        .library_status(LibraryStatusInput {
            title_id: Some("title-bi".to_owned()),
        })
        .await
        .expect("initial status");
    assert_eq!(initial_status.items.len(), 1);
    assert!(!initial_status.items[0].ready);
    assert_eq!(
        initial_status.items[0].missing_languages,
        vec!["en".to_owned(), "th".to_owned()]
    );

    let session = Session::open(&app, TARGET_API, context.clone());
    let mut ready_sub = session
        .subscribe(
            "library.ready",
            json!({ "titleId": "title-bi" }),
            SubscribeOptions::default(),
        )
        .expect("subscribe library.ready");

    let first_en = context
        .subtitle_get(SubtitleGetInput {
            media_file_id: imported.media_file_id.clone(),
            language: "en".to_owned(),
            candidate_id: None,
            extract_embedded: None,
            allow_translate: None,
        })
        .await
        .expect("first en subtitle");
    assert!(!first_en.ready, "partial coverage must report ready: false");

    let repeat_en = context
        .subtitle_get(SubtitleGetInput {
            media_file_id: imported.media_file_id.clone(),
            language: "en".to_owned(),
            candidate_id: None,
            extract_embedded: Some(true),
            allow_translate: None,
        })
        .await
        .expect("repeat en subtitle");
    assert_eq!(
        repeat_en.subtitle.subtitle_id, first_en.subtitle.subtitle_id,
        "repeated subtitle.get must upsert in place"
    );
    assert!(!repeat_en.ready);

    let after_en_status = context
        .library_status(LibraryStatusInput {
            title_id: Some("title-bi".to_owned()),
        })
        .await
        .expect("status after en");
    assert_eq!(after_en_status.items[0].subtitles.len(), 1);
    assert!(!after_en_status.items[0].ready);
    assert_eq!(
        after_en_status.items[0].missing_languages,
        vec!["th".to_owned()]
    );

    let first_th = context
        .subtitle_get(SubtitleGetInput {
            media_file_id: imported.media_file_id.clone(),
            language: "th".to_owned(),
            candidate_id: None,
            extract_embedded: None,
            allow_translate: Some(true),
        })
        .await
        .expect("first th subtitle");
    assert!(
        first_th.ready,
        "completing wanted languages transitions to ready"
    );

    let ready_occ = tokio::time::timeout(HANG_GUARD, ready_sub.next())
        .await
        .expect("ready event timeout")
        .expect("ready stream item")
        .expect("ready occurrence");
    assert_eq!(ready_occ.data["mediaFileId"], json!(imported.media_file_id));
    assert_eq!(ready_occ.data["titleId"], json!("title-bi"));
    assert_eq!(ready_occ.data["verifiedLanguages"], json!(["en", "th"]));

    let repeat_th = context
        .subtitle_get(SubtitleGetInput {
            media_file_id: imported.media_file_id.clone(),
            language: "th".to_owned(),
            candidate_id: None,
            extract_embedded: None,
            allow_translate: Some(true),
        })
        .await
        .expect("repeat th subtitle");
    assert_eq!(
        repeat_th.subtitle.subtitle_id, first_th.subtitle.subtitle_id,
        "repeated th subtitle.get must not duplicate record"
    );
    assert!(repeat_th.ready);

    let final_status = context
        .library_status(LibraryStatusInput {
            title_id: Some("title-bi".to_owned()),
        })
        .await
        .expect("final status");
    assert_eq!(final_status.items[0].subtitles.len(), 2);
    assert!(final_status.items[0].ready);
    assert!(final_status.items[0].missing_languages.is_empty());

    let sentinel = context
        .publish_event(DomainEvent::LibraryReady(
            rustarrr::schema::LibraryReadyPayload {
                media_file_id: "sentinel-file".to_owned(),
                title_id: "title-bi".to_owned(),
                path: "/sentinel".to_owned(),
                verified_languages: vec!["en".to_owned()],
            },
        ))
        .await
        .expect("publish sentinel");
    let next_occ = tokio::time::timeout(HANG_GUARD, ready_sub.next())
        .await
        .expect("sentinel timeout")
        .expect("sentinel item")
        .expect("sentinel occurrence");
    assert_eq!(
        next_occ.data["mediaFileId"],
        json!("sentinel-file"),
        "repeated subtitle.get must not re-emit library.ready before sentinel {}",
        sentinel.event_id
    );
    ready_sub.cancel();
    session.close();
}

#[tokio::test]
async fn event_bus_preserves_truncated_across_eviction_filter_age_lag_and_future_cursor() {
    let make_episode = |title_id: &str, ep: u32| {
        DomainEvent::EpisodeAired(EpisodeAiredPayload {
            title_id: title_id.to_owned(),
            episode_id: format!("{title_id}-e{ep}"),
            season_number: 1,
            episode_number: ep,
            search_started: true,
        })
    };

    let evicted_store = Arc::new(Store::connect_memory().await.expect("evicted store"));
    let evicted_bus = StoreEventBus::start(Arc::clone(&evicted_store))
        .await
        .expect("evicted bus");
    let e1 = evicted_bus
        .publish(make_episode("title-evicted", 1))
        .await
        .expect("e1");
    let e2 = evicted_bus
        .publish(make_episode("title-other", 2))
        .await
        .expect("e2");
    evicted_bus
        .publish(make_episode("title-other", 3))
        .await
        .expect("e3");
    evicted_store
        .prune_events_before(e2.sequence)
        .await
        .expect("prune seq 1");
    let _ = e1;
    let mut filtered_evicted =
        subscribe_filtered(&evicted_bus, Some("0"), None, |event| match event {
            DomainEvent::EpisodeAired(payload) if payload.title_id == "title-target" => {
                Some(payload.clone())
            }
            _ => None,
        });
    evicted_bus
        .publish(make_episode("title-target", 4))
        .await
        .expect("e4");
    evicted_bus
        .publish(make_episode("title-target", 5))
        .await
        .expect("e5");

    let first = tokio::time::timeout(HANG_GUARD, filtered_evicted.next())
        .await
        .expect("evicted first timeout")
        .expect("evicted first item")
        .expect("evicted first emitted");
    assert_eq!(first.data.episode_number, 4);
    assert!(
        first.truncated,
        "truncated must survive filter-discarded replay records until first matching delivery"
    );

    let second = tokio::time::timeout(HANG_GUARD, filtered_evicted.next())
        .await
        .expect("evicted second timeout")
        .expect("evicted second item")
        .expect("evicted second emitted");
    assert_eq!(second.data.episode_number, 5);
    assert!(!second.truncated, "truncated must clear after delivery");

    let full_prune_store = Arc::new(Store::connect_memory().await.expect("full prune store"));
    let full_prune_bus = StoreEventBus::start(Arc::clone(&full_prune_store))
        .await
        .expect("full prune bus");
    let fp1 = full_prune_bus
        .publish(make_episode("title-full-prune", 1))
        .await
        .expect("fp1");
    let fp2 = full_prune_bus
        .publish(make_episode("title-full-prune", 2))
        .await
        .expect("fp2");
    full_prune_store
        .prune_events_before(fp2.sequence + 1)
        .await
        .expect("prune entire log");
    let mut full_prune_stream = subscribe_filtered(
        &full_prune_bus,
        Some(&fp1.sequence.to_string()),
        None,
        |event| match event {
            DomainEvent::EpisodeAired(payload) => Some(payload.clone()),
            _ => None,
        },
    );
    full_prune_bus
        .publish(make_episode("title-full-prune", 3))
        .await
        .expect("fp3");
    let fp_item = tokio::time::timeout(HANG_GUARD, full_prune_stream.next())
        .await
        .expect("full prune timeout")
        .expect("full prune item")
        .expect("full prune emitted");
    assert_eq!(fp_item.data.episode_number, 3);
    assert!(
        fp_item.truncated,
        "pruning the entire event_log ahead of a cursor must still mark the next event truncated"
    );

    let age_store = Arc::new(Store::connect_memory().await.expect("age store"));
    let age_bus = StoreEventBus::start(age_store).await.expect("age bus");
    let old_time = Utc::now() - chrono::Duration::hours(1);
    age_bus
        .publish_at(make_episode("title-age", 1), old_time)
        .await
        .expect("old event");
    age_bus
        .publish_at(make_episode("title-age", 2), Utc::now())
        .await
        .expect("fresh event");
    let mut age_stream =
        subscribe_filtered(&age_bus, Some("0"), Some(60_000), |event| match event {
            DomainEvent::EpisodeAired(payload) => Some(payload.clone()),
            _ => None,
        });
    let aged = tokio::time::timeout(HANG_GUARD, age_stream.next())
        .await
        .expect("age timeout")
        .expect("age item")
        .expect("age emitted");
    assert_eq!(aged.data.episode_number, 2);
    assert!(
        aged.truncated,
        "age-skipped events must mark first delivered occurrence truncated"
    );

    let lag_store = Arc::new(Store::connect_memory().await.expect("lag store"));
    let lag_bus = StoreEventBus::start_with_capacity(lag_store, 2)
        .await
        .expect("lag bus");
    let mut lag_stream = subscribe_filtered(&lag_bus, None, None, |event| match event {
        DomainEvent::EpisodeAired(payload) if payload.title_id == "title-lag-target" => {
            Some(payload.clone())
        }
        _ => None,
    });
    for ep in 1..=5 {
        lag_bus
            .publish(make_episode("title-other", ep))
            .await
            .expect("lag filler");
    }
    let last_env = lag_bus
        .publish(make_episode("title-lag-target", 6))
        .await
        .expect("lag target");
    tokio::time::timeout(HANG_GUARD, lag_bus.wait_for_pump_seq(last_env.sequence))
        .await
        .expect("wait for lag pump");
    let lagged = tokio::time::timeout(HANG_GUARD, lag_stream.next())
        .await
        .expect("lag timeout")
        .expect("lag item")
        .expect("lag emitted");
    assert_eq!(lagged.data.episode_number, 6);
    assert!(
        lagged.truncated,
        "broadcast lag must persist across filter-discarded events"
    );

    let future_store = Arc::new(Store::connect_memory().await.expect("future store"));
    let future_bus = StoreEventBus::start(future_store)
        .await
        .expect("future bus");
    future_bus
        .publish(make_episode("title-future", 1))
        .await
        .expect("f1");
    let mut future_stream =
        subscribe_filtered(&future_bus, Some("999"), None, |event| match event {
            DomainEvent::EpisodeAired(payload) => Some(payload.clone()),
            _ => None,
        });
    future_bus
        .publish(make_episode("title-future", 2))
        .await
        .expect("f2");
    let future_item = tokio::time::timeout(HANG_GUARD, future_stream.next())
        .await
        .expect("future cursor timeout")
        .expect("future cursor item")
        .expect("future cursor emitted");
    assert_eq!(future_item.data.episode_number, 2);
    assert!(
        future_item.truncated,
        "future cursor must clamp to current tail and mark first live occurrence truncated"
    );

    let corrupt_store = Arc::new(Store::connect_memory().await.expect("corrupt store"));
    let corrupt_bus = StoreEventBus::start(Arc::clone(&corrupt_store))
        .await
        .expect("corrupt bus");
    corrupt_store
        .append_event("episode.aired", None, json!({ "corrupt": true }), None)
        .await
        .expect("append malformed event");
    corrupt_bus
        .publish(make_episode("title-after-corrupt", 7))
        .await
        .expect("valid event after corrupt");
    let mut corrupt_stream =
        subscribe_filtered(&corrupt_bus, Some("0"), None, |event| match event {
            DomainEvent::EpisodeAired(payload) => Some(payload.clone()),
            _ => None,
        });
    let after_corrupt = tokio::time::timeout(HANG_GUARD, corrupt_stream.next())
        .await
        .expect("corrupt timeout")
        .expect("corrupt item")
        .expect("corrupt emitted");
    assert_eq!(after_corrupt.data.episode_number, 7);
    assert!(
        after_corrupt.truncated,
        "failed event hydration must signal truncated on the next delivered occurrence"
    );
}

#[tokio::test]
async fn daemon_readiness_watch_notifies_late_waiters_and_clears_on_shutdown() {
    let late_ctx = AppContext::in_memory().await.expect("late ctx");
    late_ctx.notify_serving("http://127.0.0.1:19999".to_owned());
    let late_url = tokio::time::timeout(HANG_GUARD, late_ctx.wait_serving_url())
        .await
        .expect("late waiter timeout");
    assert_eq!(late_url, "http://127.0.0.1:19999");

    let app = build_app().expect("build app");
    let context = Arc::new(AppContext::in_memory().await.expect("daemon ctx"));
    let session = Session::open(&app, TARGET_CLI, context.clone());
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    let task = tokio::spawn({
        let session = session.clone();
        async move {
            session
                .invoke(
                    "daemon.serve",
                    json!({ "host": "127.0.0.1", "port": 0 }),
                    &cancel,
                )
                .await
        }
    });

    let url = tokio::time::timeout(HANG_GUARD, context.wait_serving_url())
        .await
        .expect("daemon start timeout");
    assert!(url.starts_with("http://127.0.0.1:"));

    let bin = env!("CARGO_BIN_EXE_rustarrr");
    let health_ok = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .args(["--healthcheck", &format!("{url}/api")])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("--healthcheck live timeout")
    .expect("run --healthcheck against live daemon");
    assert!(
        health_ok.status.success(),
        "--healthcheck must succeed against live daemon: {}",
        String::from_utf8_lossy(&health_ok.stderr)
    );

    context
        .store()
        .upsert_indexer(&rustarrr_store::IndexerRecord {
            id: "idx-degraded-liveness".to_owned(),
            name: "Degraded Indexer".to_owned(),
            definition: "torznab".to_owned(),
            enabled: true,
            priority: 25,
            settings: json!({ "url": "http://127.0.0.1:1/api" }),
            backoff_until: Some(chrono::Utc::now() + chrono::Duration::minutes(10)),
            last_error: Some("HTTP 405".to_owned()),
        })
        .await
        .expect("seed backed-off indexer");

    let degraded_health = context.health_get().await.expect("degraded health_get");
    assert!(
        !degraded_health.healthy,
        "health.get must still report healthy=false when an indexer is backed off"
    );

    let health_degraded = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .args(["--healthcheck", &format!("{url}/api")])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("--healthcheck degraded timeout")
    .expect("run --healthcheck against live daemon with backed-off indexer");
    assert!(
        health_degraded.status.success(),
        "--healthcheck must stay green when only an external indexer is backed off: {}",
        String::from_utf8_lossy(&health_degraded.stderr)
    );

    trigger.cancel();

    let outcome = tokio::time::timeout(HANG_GUARD, task)
        .await
        .expect("daemon stop timeout")
        .expect("daemon join");
    assert!(matches!(outcome, Outcome::Value(_)));
    assert_eq!(
        context.current_serving_url(),
        None,
        "daemon shutdown must clear serving_url"
    );

    let health_down = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .args(["--healthcheck", &format!("{url}/api")])
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("--healthcheck stopped timeout")
    .expect("run --healthcheck against stopped daemon");
    assert!(
        !health_down.status.success(),
        "--healthcheck must fail once daemon stops"
    );

    let bad_shadow = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .arg("health")
            .env("RUSTARRR_SHADOW_MODE", "tru")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("invalid RUSTARRR_SHADOW_MODE timeout")
    .expect("run rustarrr with invalid RUSTARRR_SHADOW_MODE");
    assert!(
        !bad_shadow.status.success(),
        "invalid RUSTARRR_SHADOW_MODE must fail at startup"
    );
    assert!(
        String::from_utf8_lossy(&bad_shadow.stderr).contains("RUSTARRR_SHADOW_MODE"),
        "expected RUSTARRR_SHADOW_MODE error, got: {}",
        String::from_utf8_lossy(&bad_shadow.stderr)
    );

    let forwarded_shadow = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .arg("health")
            .env("RUSTARRR_SHADOW_MODE", "true")
            .env("RUSTARRR_URL", format!("{url}/api"))
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("forwarded shadow mode timeout")
    .expect("run rustarrr with RUSTARRR_URL and RUSTARRR_SHADOW_MODE=true");
    assert!(
        !forwarded_shadow.status.success(),
        "RUSTARRR_URL combined with RUSTARRR_SHADOW_MODE=true must fail at startup"
    );
    assert!(
        String::from_utf8_lossy(&forwarded_shadow.stderr).contains("RUSTARRR_URL"),
        "expected RUSTARRR_URL shadow rejection error, got: {}",
        String::from_utf8_lossy(&forwarded_shadow.stderr)
    );

    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let non_utf8_shadow = tokio::time::timeout(
            HANG_GUARD,
            tokio::process::Command::new(bin)
                .arg("health")
                .env("RUSTARRR_SHADOW_MODE", OsStr::from_bytes(&[0xff]))
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("non-UTF-8 RUSTARRR_SHADOW_MODE timeout")
        .expect("run rustarrr with non-UTF-8 RUSTARRR_SHADOW_MODE");
        assert!(
            !non_utf8_shadow.status.success(),
            "non-UTF-8 RUSTARRR_SHADOW_MODE must fail at startup"
        );
        assert!(
            String::from_utf8_lossy(&non_utf8_shadow.stderr).contains("UTF-8"),
            "expected UTF-8 error for non-UTF-8 RUSTARRR_SHADOW_MODE, got: {}",
            String::from_utf8_lossy(&non_utf8_shadow.stderr)
        );
    }

    session.close();
}

#[tokio::test]
async fn shadow_mode_forbids_grabs_and_media_writes_while_allowing_reads() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    seed_fixture_store(&store, &lib_root, &dl_root).await;

    let app = build_app().expect("build app");
    let context = Arc::new(
        AppContext::from_store(store, false)
            .await
            .expect("ctx")
            .with_shadow_mode(true),
    );
    let session = Session::open(&app, TARGET_CLI, context);
    let cancel = CancellationToken::new();

    for (cap, input) in [
        (
            "download.grab",
            json!({ "titleId": "title-1", "releaseGuid": "rel-1", "protocol": "real_debrid" }),
        ),
        (
            "download.magnet",
            json!({ "magnetUri": "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567", "titleId": "title-1" }),
        ),
        (
            "download.cancel",
            json!({ "downloadId": "dl-1", "deleteData": false }),
        ),
        (
            "library.import",
            json!({ "titleId": "title-1", "sourcePath": "/downloads/in.mkv", "season": 1, "episode": 1 }),
        ),
        (
            "library.remove",
            json!({ "titleId": "title-1", "deleteFiles": true, "cancelDownloads": true }),
        ),
        (
            "subtitle.get",
            json!({ "mediaFileId": "file-1", "language": "th", "allowTranslate": true }),
        ),
        (
            "subtitle.sync",
            json!({ "subtitleId": "sub-1", "mode": "cue" }),
        ),
    ] {
        let outcome = session.invoke(cap, input, &cancel).await;
        assert!(
            matches!(
                outcome,
                Outcome::CallFailure(ref cf) if cf.kind == acid_cat_core::Kind::Forbidden
            ),
            "shadow mode must forbid {cap}, got {outcome:?}"
        );
    }

    for (cap, input) in [
        ("health.get", json!({})),
        ("library.list", json!({})),
        ("download.releases", json!({ "titleId": "title-1" })),
    ] {
        let outcome = session.invoke(cap, input, &cancel).await;
        assert!(
            matches!(outcome, Outcome::Value(_)),
            "shadow mode must still allow read-only {cap}, got {outcome:?}"
        );
    }
    session.close();
}

#[tokio::test]
async fn shadow_mode_blocks_startup_download_resume_and_polling_with_zero_backend_hits() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&dl_root).expect("dl root");
    let store = Arc::new(Store::connect_memory().await.expect("store"));

    let req = DomainDownloadRequest {
        release_guid: "queued-guid-1".to_owned(),
        title: "Pending.Shadow.Film.2025.1080p.WEB-DL-GRP".to_owned(),
        magnet_uri: Some("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned()),
        torrent_url: None,
        info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        save_dir: Some(dl_root.to_string_lossy().into_owned()),
        sequential: false,
    };
    store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: DomainDownloadItem {
                    id: "dl-pending-shadow".to_owned(),
                    protocol: DomainProtocol::RealDebrid,
                    name: req.title.clone(),
                    state: DomainDownloadState::Queued,
                    progress_bps: 0,
                    total_bytes: 0,
                    downloaded_bytes: 0,
                    output_path: None,
                    error: None,
                },
                imported: false,
                external_id: None,
                orchestrator_state: Some("queued".to_owned()),
                failure_cause: None,
                request: Some(json!({
                    "request": req,
                    "torrent_bytes_b64": serde_json::Value::Null,
                    "seeding_policy": rustarrr_download::SeedingPolicy::default(),
                    "magnet_conversion_polls": 0
                })),
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("persist queued checkpoint");

    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_shadow_mode(true);
    let (shadow_ctx, backend) = attach_mock_downloads(base_ctx, dl_root, false).await;

    shadow_ctx.resume_downloads_if_allowed().await;
    shadow_ctx.poll_downloads_once().await;
    assert_eq!(
        backend.rd_submits.load(Ordering::Acquire),
        0,
        "shadow mode must never submit persisted queued downloads at startup"
    );
    assert_eq!(
        download_state(&shadow_ctx, "dl-pending-shadow").await,
        Some(DownloadState::Queued)
    );

    let live_ctx = shadow_ctx.with_shadow_mode(false);
    live_ctx.resume_downloads_if_allowed().await;
    assert_eq!(
        backend.rd_submits.load(Ordering::Acquire),
        1,
        "disabling shadow mode must allow resume_downloads_if_allowed to submit pending downloads"
    );
}

#[tokio::test]
async fn orchestrated_download_lifecycle_progresses_completes_and_forbids_terminal_cancel() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    seed_fixture_store(&store, &lib_root, &dl_root).await;

    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]));
    let (ctx, backend) = attach_mock_downloads(base_ctx, dl_root, true).await;

    let mag = ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("title-1".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start qbittorrent magnet");
    ctx.poll_downloads_once().await;
    assert_eq!(
        download_state(&ctx, &mag.download_id).await,
        Some(DownloadState::Downloading)
    );

    backend.qb_completed.store(true, Ordering::Release);
    ctx.poll_downloads_once().await;
    assert_eq!(
        download_state(&ctx, &mag.download_id).await,
        Some(DownloadState::Completed)
    );
    let cancels_before = backend.qb_cancels.load(Ordering::Acquire);
    let completed_cancel = ctx
        .download_cancel(DownloadCancelInput {
            download_id: mag.download_id.clone(),
            delete_data: Some(true),
        })
        .await;
    assert!(
        matches!(
            completed_cancel,
            Err(DownloadCancelFailure::InvalidState {
                state: DownloadState::Completed,
                ..
            })
        ),
        "cancelling a completed download must fail with InvalidState to protect completed data, got {completed_cancel:?}"
    );
    assert_eq!(
        backend.qb_cancels.load(Ordering::Acquire),
        cancels_before,
        "completed download cancel rejection must not invoke backend deletion"
    );
    assert_eq!(
        download_state(&ctx, &mag.download_id).await,
        Some(DownloadState::Completed)
    );

    let grabbed = ctx
        .download_grab(DownloadGrabInput {
            title_id: "title-1".to_owned(),
            release_guid: "rel-1".to_owned(),
            protocol: Some(DownloadProtocol::RealDebrid),
            force: None,
        })
        .await
        .expect("grab release via orchestrator");
    let cancelled = ctx
        .download_cancel(DownloadCancelInput {
            download_id: grabbed.download_id.clone(),
            delete_data: Some(true),
        })
        .await
        .expect("cancel active orchestrated download");
    assert!(cancelled.cancelled);
    assert!(backend.rd_cancels.load(Ordering::Acquire) >= 1);
    assert_eq!(
        download_state(&ctx, &grabbed.download_id).await,
        Some(DownloadState::Failed)
    );
    let second_cancel = ctx
        .download_cancel(DownloadCancelInput {
            download_id: grabbed.download_id,
            delete_data: Some(false),
        })
        .await;
    assert!(
        matches!(
            second_cancel,
            Err(DownloadCancelFailure::InvalidState { .. })
        ),
        "cancelling an already-cancelled download must fail with InvalidState, got {second_cancel:?}"
    );
}

#[tokio::test]
async fn concurrent_cancel_during_completing_poll_rejects_under_job_lock() {
    let tmp = TempDir::new().expect("tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    seed_fixture_store(&store, &lib_root, &dl_root).await;

    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]));
    let (ctx, backend) = attach_mock_downloads(base_ctx, dl_root, true).await;

    let racing = ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("title-1".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start racing magnet");
    let poll_entered = Arc::new(tokio::sync::Notify::new());
    let release_poll = Arc::new(tokio::sync::Notify::new());
    *backend.qb_poll_gate.lock().await =
        Some((Arc::clone(&poll_entered), Arc::clone(&release_poll)));
    backend.qb_completed.store(true, Ordering::Release);

    let poll_task = tokio::spawn({
        let ctx = ctx.clone();
        async move {
            ctx.poll_downloads_once().await;
        }
    });
    tokio::time::timeout(HANG_GUARD, poll_entered.notified())
        .await
        .expect("poll must reach backend response barrier");

    let mut cancel_wait_rx = backend.orch.subscribe_cancel_lock_wait();
    let cancel_task = tokio::spawn({
        let ctx = ctx.clone();
        let id = racing.download_id.clone();
        async move {
            ctx.download_cancel(DownloadCancelInput {
                download_id: id,
                delete_data: Some(true),
            })
            .await
        }
    });
    tokio::time::timeout(HANG_GUARD, cancel_wait_rx.changed())
        .await
        .expect("cancel must reach job_lock wait before releasing poll")
        .expect("cancel wait watch open");
    release_poll.notify_one();

    tokio::time::timeout(HANG_GUARD, poll_task)
        .await
        .expect("poll join timeout")
        .expect("poll join");
    let race_cancel = tokio::time::timeout(HANG_GUARD, cancel_task)
        .await
        .expect("cancel join timeout")
        .expect("cancel join");
    assert!(
        matches!(
            race_cancel,
            Err(DownloadCancelFailure::InvalidState {
                state: DownloadState::Completed,
                ..
            })
        ),
        "concurrent download.cancel arriving during completing poll must be rejected under job_lock, got {race_cancel:?}"
    );
    assert_eq!(
        backend.qb_delete_files_cancels.load(Ordering::Acquire),
        0,
        "concurrent cancel against completing download must never send deleteFiles=true to backend"
    );
    assert_eq!(
        download_state(&ctx, &racing.download_id).await,
        Some(DownloadState::Completed)
    );
}

#[tokio::test]
async fn daemon_bind_error_cancels_poller_and_timer_progresses_downloads() {
    let app = build_app().expect("build app");

    let occupied = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind occupied port");
    let occupied_port = occupied.local_addr().expect("occupied addr").port();
    let bind_ctx = Arc::new(AppContext::in_memory().await.expect("bind ctx"));
    let bind_session = Session::open(&app, TARGET_CLI, bind_ctx);
    let bind_cancel = CancellationToken::new();
    let bind_outcome = tokio::time::timeout(
        HANG_GUARD,
        bind_session.invoke(
            "daemon.serve",
            json!({ "host": "127.0.0.1", "port": occupied_port, "capnpPort": 0 }),
            &bind_cancel,
        ),
    )
    .await
    .expect("daemon.serve must not hang waiting on poller when HTTP bind fails");
    assert!(
        !matches!(bind_outcome, Outcome::Value(_)),
        "binding an occupied port must return an error, got {bind_outcome:?}"
    );
    drop(occupied);
    bind_session.close();

    let tmp = TempDir::new().expect("daemon timer tmp");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib");
    std::fs::create_dir_all(&dl_root).expect("dl");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    seed_fixture_store(&store, &lib_root, &dl_root).await;

    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("timer ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]))
        .with_download_poll_interval(Duration::from_millis(50));
    let (wired_ctx, backend) = attach_mock_downloads(base_ctx, dl_root, true).await;
    let ctx = Arc::new(wired_ctx);

    let cli_session = Session::open(&app, TARGET_CLI, ctx.clone());
    let api_session = Session::open(&app, TARGET_API, ctx.clone());
    let serve_cancel = CancellationToken::new();
    let serve_task = tokio::spawn({
        let cli_session = cli_session.clone();
        let cancel = serve_cancel.clone();
        async move {
            cli_session
                .invoke(
                    "daemon.serve",
                    json!({ "host": "127.0.0.1", "port": 0, "capnpPort": 0 }),
                    &cancel,
                )
                .await
        }
    });
    let _url = tokio::time::timeout(HANG_GUARD, ctx.wait_serving_url())
        .await
        .expect("daemon listen");

    let mag = ctx
        .download_magnet(DownloadMagnetInput {
            magnet_uri: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            title_id: Some("title-1".to_owned()),
            protocol: Some(DownloadProtocol::QBittorrent),
            sequential: Some(false),
        })
        .await
        .expect("start magnet under daemon timer");
    let mut completed_sub = api_session
        .subscribe(
            "download.completed",
            json!({ "downloadId": mag.download_id }),
            SubscribeOptions::default(),
        )
        .expect("subscribe download.completed");

    backend.qb_completed.store(true, Ordering::Release);
    let completed_occ = tokio::time::timeout(HANG_GUARD, completed_sub.next())
        .await
        .expect("daemon timer must progress download to completion without manual polling")
        .expect("completed item")
        .expect("completed occ");
    assert_eq!(completed_occ.data["downloadId"], json!(mag.download_id));
    assert_eq!(
        download_state(&ctx, &mag.download_id).await,
        Some(DownloadState::Completed)
    );

    completed_sub.cancel();
    serve_cancel.cancel();
    let serve_res = tokio::time::timeout(HANG_GUARD, serve_task)
        .await
        .expect("daemon shutdown timeout")
        .expect("daemon task join");
    assert!(matches!(serve_res, Outcome::Value(_)));
    api_session.close();
    cli_session.close();
}
