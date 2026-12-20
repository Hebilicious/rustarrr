mod support;

use std::sync::Arc;
use std::time::Duration;

use acid_cat_core::{Outcome, Session, SubscribeOptions};
use chrono::Utc;
use futures::StreamExt;
use proptest::prelude::*;
use rustarrr_app::bus::subscribe_filtered;
use rustarrr_app::schema::{
    DownloadCancelFailure, DownloadCancelInput, DownloadEventFilter, DownloadGrabInput,
    DownloadProtocol, DownloadState, EpisodeAiredPayload, LibraryAddInput, LibraryImportInput,
    LibraryStatusInput, MediaKind, ProfileSetInput, SubtitleGetInput,
};
use rustarrr_app::surfaces::{TARGET_API, TARGET_CLI};
use rustarrr_app::{AppContext, DomainEvent, DownloadEvent, StoreEventBus, build_app};
use rustarrr_import::ImportRoots;
use rustarrr_store::Store;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use support::{MockSubtitleProvider, build_test_mkv, seed_fixture_store};

const HANG_GUARD: Duration = Duration::from_secs(10);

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
            rustarrr_app::schema::LibraryReadyPayload {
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

    let age_store = Arc::new(Store::connect_memory().await.expect("age store"));
    let age_bus = StoreEventBus::start(age_store).await.expect("age bus");
    let old_time = Utc::now() - chrono::Duration::seconds(60);
    age_bus
        .publish_at(make_episode("title-age", 1), old_time)
        .await
        .expect("old event");
    age_bus
        .publish_at(make_episode("title-age", 2), Utc::now())
        .await
        .expect("fresh event");
    let mut age_stream =
        subscribe_filtered(&age_bus, Some("0"), Some(5_000), |event| match event {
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
    lag_bus
        .publish(make_episode("title-lag-target", 6))
        .await
        .expect("lag target");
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
        ("shadow.diff", json!({})),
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

fn arb_download_event() -> impl Strategy<Value = DownloadEvent> {
    prop_oneof![
        Just(DownloadEvent::BeginResolve),
        (0u16..=10_000u16, 0u64..=10_000u64).prop_map(|(bps, bytes)| DownloadEvent::Progress {
            progress_bps: bps,
            downloaded_bytes: bytes,
            total_bytes: 10_000,
        }),
        Just(DownloadEvent::Pause),
        Just(DownloadEvent::Resume),
        Just(DownloadEvent::RerouteToBitTorrent {
            cause: "infringing".to_owned(),
        }),
        Just(DownloadEvent::RerouteToBitTorrent {
            cause: "magnet_conversion".to_owned(),
        }),
        Just(DownloadEvent::Complete {
            output_path: "/downloads/item.mkv".to_owned(),
        }),
        Just(DownloadEvent::StartSeeding),
        Just(DownloadEvent::Fail {
            cause: "tracker error".to_owned(),
        }),
        Just(DownloadEvent::Cancel),
    ]
}

fn independent_download_model(
    state: DownloadState,
    protocol: DownloadProtocol,
    event: &DownloadEvent,
) -> Option<(DownloadState, DownloadProtocol)> {
    match (state, event) {
        (DownloadState::Queued, DownloadEvent::BeginResolve) => {
            Some((DownloadState::Resolving, protocol))
        }
        (
            DownloadState::Queued
            | DownloadState::Resolving
            | DownloadState::Downloading
            | DownloadState::ReroutedToBitTorrent,
            DownloadEvent::Progress { .. },
        ) => Some((DownloadState::Downloading, protocol)),
        (
            DownloadState::Queued
            | DownloadState::Resolving
            | DownloadState::Downloading
            | DownloadState::ReroutedToBitTorrent,
            DownloadEvent::Pause,
        ) => Some((DownloadState::Paused, protocol)),
        (DownloadState::Paused, DownloadEvent::Resume) => {
            Some((DownloadState::Downloading, protocol))
        }
        (
            DownloadState::Queued | DownloadState::Resolving | DownloadState::Downloading,
            DownloadEvent::RerouteToBitTorrent { cause },
        ) if protocol == DownloadProtocol::RealDebrid
            && cause.eq_ignore_ascii_case("infringing") =>
        {
            Some((
                DownloadState::ReroutedToBitTorrent,
                DownloadProtocol::BitTorrent,
            ))
        }
        (DownloadState::ReroutedToBitTorrent, DownloadEvent::BeginResolve) => {
            Some((DownloadState::Resolving, protocol))
        }
        (
            DownloadState::Queued
            | DownloadState::Resolving
            | DownloadState::Downloading
            | DownloadState::ReroutedToBitTorrent,
            DownloadEvent::Complete { .. },
        ) => Some((DownloadState::Completed, protocol)),
        (DownloadState::Completed, DownloadEvent::StartSeeding) => {
            Some((DownloadState::Seeding, protocol))
        }
        (
            DownloadState::Queued
            | DownloadState::Resolving
            | DownloadState::Downloading
            | DownloadState::Paused
            | DownloadState::ReroutedToBitTorrent,
            DownloadEvent::Fail { .. } | DownloadEvent::Cancel,
        ) => Some((DownloadState::Failed, protocol)),
        _ => None,
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn download_lifecycle_matches_state_machine_and_forbids_terminal_mutations(
        events in prop::collection::vec(arb_download_event(), 1..=25)
    ) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let check: Result<(), TestCaseError> = rt.block_on(async {
            let tmp = TempDir::new().expect("tempdir");
            let lib_root = tmp.path().join("library");
            let dl_root = tmp.path().join("downloads");
            std::fs::create_dir_all(&lib_root).expect("lib");
            std::fs::create_dir_all(&dl_root).expect("dl");
            let store = Arc::new(Store::connect_memory().await.expect("store"));
            seed_fixture_store(&store, &lib_root, &dl_root).await;
            let context = AppContext::from_store(store, false).await.expect("ctx");

            let grabbed = context
                .download_grab(DownloadGrabInput {
                    title_id: "title-1".to_owned(),
                    release_guid: "rel-1".to_owned(),
                    protocol: Some(DownloadProtocol::RealDebrid),
                    force: None,
                })
                .await
                .expect("grab release");
            let download_id = grabbed.download_id;
            let mut model_state = DownloadState::Queued;
            let mut model_protocol = DownloadProtocol::RealDebrid;
            let mut completed_count = 0usize;
            let mut failed_count = 0usize;

            for event in events {
                let expected = independent_download_model(model_state, model_protocol, &event);
                let actual = match &event {
                    DownloadEvent::Cancel => {
                        let res = context
                            .download_cancel(DownloadCancelInput {
                                download_id: download_id.clone(),
                                delete_data: Some(false),
                            })
                            .await;
                        match res {
                            Ok(_) => Ok(DownloadState::Failed),
                            Err(DownloadCancelFailure::InvalidState { state, .. }) => Err(state),
                            Err(other) => panic!("unexpected cancel error: {other:?}"),
                        }
                    }
                    _ => context
                        .apply_download_event(&download_id, event.clone())
                        .await
                        .map_err(|err| err.from),
                };

                match (expected, actual) {
                    (Some((exp_next, exp_proto)), Ok(act_next)) => {
                        prop_assert_eq!(act_next, exp_next);
                        model_state = exp_next;
                        model_protocol = exp_proto;
                        match event {
                            DownloadEvent::Complete { .. } => completed_count += 1,
                            DownloadEvent::Fail { .. }
                            | DownloadEvent::Cancel
                            | DownloadEvent::RerouteToBitTorrent { .. } => failed_count += 1,
                            _ => {}
                        }
                    }
                    (None, Err(act_from)) => {
                        prop_assert_eq!(act_from, model_state);
                    }
                    (exp, act) => {
                        prop_assert!(
                            false,
                            "mismatch for event {:?} in state {:?}/{:?}: expected {:?}, got {:?}",
                            event,
                            model_state,
                            model_protocol,
                            exp,
                            act
                        );
                    }
                }

                prop_assert_eq!(context.download_state(&download_id).await, Some(model_state));
            }

            if matches!(model_state, DownloadState::Completed | DownloadState::Seeding) {
                prop_assert!(
                    context
                        .complete_download(&download_id, "/dup.mkv".to_owned())
                        .await
                        .is_err()
                );
                let cancel_rejected = matches!(
                    context
                        .download_cancel(DownloadCancelInput {
                            download_id: download_id.clone(),
                            delete_data: Some(false),
                        })
                        .await,
                    Err(DownloadCancelFailure::InvalidState { .. })
                );
                prop_assert!(
                    cancel_rejected,
                    "cancelling a completed/seeding download must fail with InvalidState"
                );
            }

            let filter = DownloadEventFilter {
                download_id: Some(download_id.clone()),
                title_id: None,
            };
            let persisted = context
                .store()
                .events_after(0)
                .await
                .expect("read persisted events");
            let mut c = 0usize;
            let mut f = 0usize;
            for rec in persisted {
                if let Some(env) =
                    rustarrr_app::bus::hydrate_event_record(context.store(), rec).await
                {
                    match env.event {
                        DomainEvent::DownloadCompleted(p)
                            if filter.download_id.as_deref() == Some(p.download_id.as_str()) =>
                        {
                            c += 1;
                        }
                        DomainEvent::DownloadFailed(p)
                            if filter.download_id.as_deref() == Some(p.download_id.as_str()) =>
                        {
                            f += 1;
                        }
                        _ => {}
                    }
                }
            }
            prop_assert_eq!(c, completed_count);
            prop_assert_eq!(f, failed_count);
            Ok(())
        });
        check?;
    }
}
