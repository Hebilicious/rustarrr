mod support;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use axum::{Json, Router, http::StatusCode, routing::get};
use chrono::{NaiveDate, Utc};
use futures::StreamExt;
use proptest::prelude::*;
use rustarrr_app::config::{DaemonSectionConfig, RedactedUrl, RustarrrConfig, SecretValue};
use rustarrr_app::importer::{AppEndpointConfig, ImportConfig};
use rustarrr_app::scheduler::{
    AutoImportEffect, AutoImportEvent, AutoImportState, AutoImportTracker, AutoSubtitleEffect,
    AutoSubtitleEvent, AutoSubtitleState, AutoSubtitleTracker, DaemonScheduler, PeriodicLoopEffect,
    PeriodicLoopEvent, PeriodicLoopState, SchedulerIntervals, auto_import_download,
    run_aired_episode_check_once, run_rss_sync_once,
};
use rustarrr_app::schema::{LibraryAddInput, LibraryImportInput, MediaKind, ShadowDiffInput};
use rustarrr_app::{AppContext, DomainEvent};
use rustarrr_domain::{
    CanonStatus, DownloadItem, DownloadProtocol, DownloadState, Episode, EpisodeMetadata,
    ExternalIds, IndexerRelease, MediaKind as DomainMediaKind, MetadataMatch, MetadataQuery,
    MetadataSource, Season, SubtitleProvider, Title, TitleMetadata,
};
use rustarrr_import::{ImportRoots, JellyfinClient, JellyfinConfig};
use rustarrr_meta::{FribbClient, MetadataRouter, MetadataRouterConfig, SurrealMetadataCache};
use rustarrr_store::{DownloadCheckpoint, MediaTarget, ProfileRecord, Store};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use support::{MockIndexer, MockSubtitleProvider, attach_mock_downloads, build_test_mkv};

const HANG_GUARD: Duration = Duration::from_secs(15);

#[test]
fn layered_config_parses_toml_yaml_and_json_with_expected_defaults() {
    let toml_cfg = RustarrrConfig::load_from_str(
        r#"
shadow_mode = true

[import]
jellyfin_provider_id_tags = false

[daemon]
enable_scheduler = true
rss_interval_secs = 600
shadow_interval_secs = 300
aired_check_interval_secs = 1200
auto_import = true
auto_subtitles = false
"#,
        "rustarrr.toml",
    )
    .expect("load toml config");
    assert!(toml_cfg.shadow_mode);
    assert!(!toml_cfg.import.jellyfin_provider_id_tags);
    assert_eq!(toml_cfg.daemon.rss_interval_secs, 600);
    assert_eq!(toml_cfg.daemon.shadow_interval_secs, 300);
    assert_eq!(toml_cfg.daemon.aired_check_interval_secs, 1200);
    assert!(toml_cfg.daemon.auto_import);
    assert!(!toml_cfg.daemon.auto_subtitles);

    let yaml_cfg = RustarrrConfig::load_from_str(
        r#"
database:
  path: /var/lib/rustarrr/db
downloads:
  bittorrent_enabled: true
  bittorrent_listen_addr: "0.0.0.0:6881"
  poll_interval_secs: 10
"#,
        "rustarrr.yaml",
    )
    .expect("load yaml config");
    assert_eq!(
        yaml_cfg.database.path.as_deref(),
        Some(std::path::Path::new("/var/lib/rustarrr/db"))
    );
    assert!(yaml_cfg.downloads.bittorrent_enabled);
    assert_eq!(
        yaml_cfg.downloads.bittorrent_listen_addr.as_deref(),
        Some("0.0.0.0:6881")
    );
    assert_eq!(yaml_cfg.downloads.poll_interval_secs, 10);
    assert!(yaml_cfg.import.jellyfin_provider_id_tags);
    assert_eq!(yaml_cfg.daemon.rss_interval_secs, 900);
    assert_eq!(yaml_cfg.daemon.shadow_interval_secs, 900);
    assert_eq!(yaml_cfg.daemon.aired_check_interval_secs, 1800);
    assert!(yaml_cfg.daemon.enable_scheduler);
    assert!(yaml_cfg.daemon.auto_import);
    assert!(yaml_cfg.daemon.auto_subtitles);

    let json_cfg = RustarrrConfig::load_from_str(
        r#"{
            "jellyfin": { "url": "https://jellyfin.example.invalid:8096", "api_key": "jf-key" },
            "metadata": { "use_proxy": true }
        }"#,
        "rustarrr.json",
    )
    .expect("load json config");
    assert!(json_cfg.metadata.use_proxy);
    assert_eq!(
        json_cfg.jellyfin.url.as_ref().map(RedactedUrl::as_str),
        Some("https://jellyfin.example.invalid:8096")
    );
}

#[test]
fn strict_config_validation_rejects_malformed_urls_sockets_and_zero_intervals() {
    assert!(
        RustarrrConfig::load_from_str(
            r#"[database]
url = "http://127.0.0.1:8000"
"#,
            "bad-db.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[jellyfin]
url = "ftp://jellyfin.invalid"
"#,
            "bad-jf.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[downloads]
bittorrent_listen_addr = "not-a-socket-addr"
"#,
            "bad-bt.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[daemon]
rss_interval_secs = 0
"#,
            "bad-rss.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[daemon]
shadow_interval_secs = 0
"#,
            "bad-shadow.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[daemon]
aired_check_interval_secs = 0
"#,
            "bad-aired.toml",
        )
        .is_err()
    );
    assert!(
        RustarrrConfig::load_from_str(
            r#"[downloads]
poll_interval_secs = 0
"#,
            "bad-poll.toml",
        )
        .is_err()
    );
}

#[test]
fn config_debug_redacts_all_secret_fields_and_url_credentials() {
    let mut cfg = RustarrrConfig::load_from_str("", "empty.toml").expect("default config");
    let sentinels = [
        "SECRET_API_TOKEN_99",
        "SECRET_DB_TOKEN_99",
        "SECRET_DB_USER_99",
        "SECRET_DB_PASS_99",
        "SECRET_JF_KEY_99",
        "SECRET_RADARR_KEY_99",
        "SECRET_SONARR_KEY_99",
        "SECRET_PROWLARR_KEY_99",
        "SECRET_BAZARR_KEY_99",
        "SECRET_ANILIST_TOK_99",
        "SECRET_TMDB_KEY_99",
        "SECRET_TVDB_KEY_99",
        "SECRET_RD_TOKEN_99",
        "SECRET_QBIT_USER_99",
        "SECRET_QBIT_PASS_99",
        "SECRET_OS_KEY_99",
        "SECRET_SUBDL_KEY_99",
        "SECRET_LLM_KEY_99",
        "EMBEDDED_URL_PASS_99",
        "QUERY_SECRET_99",
    ];
    cfg.api_token = Some(SecretValue::new(sentinels[0]));
    cfg.database.url = Some(RedactedUrl::new(
        "wss://admin:EMBEDDED_URL_PASS_99@db.example.invalid:8443/rpc?token=QUERY_SECRET_99",
    ));
    cfg.database.token = Some(SecretValue::new(sentinels[1]));
    cfg.database.user = Some(SecretValue::new(sentinels[2]));
    cfg.database.pass = Some(SecretValue::new(sentinels[3]));
    cfg.jellyfin.url = Some(RedactedUrl::new(
        "https://jf.example.invalid?apikey=QUERY_SECRET_99",
    ));
    cfg.jellyfin.api_key = Some(SecretValue::new(sentinels[4]));
    cfg.legacy.radarr.api_key = Some(SecretValue::new(sentinels[5]));
    cfg.legacy.sonarr.api_key = Some(SecretValue::new(sentinels[6]));
    cfg.legacy.prowlarr.api_key = Some(SecretValue::new(sentinels[7]));
    cfg.legacy.bazarr.api_key = Some(SecretValue::new(sentinels[8]));
    cfg.metadata.anilist_token = Some(SecretValue::new(sentinels[9]));
    cfg.metadata.tmdb_api_key = Some(SecretValue::new(sentinels[10]));
    cfg.metadata.tvdb_api_key = Some(SecretValue::new(sentinels[11]));
    cfg.downloads.real_debrid_token = Some(SecretValue::new(sentinels[12]));
    cfg.downloads.qbittorrent_user = Some(SecretValue::new(sentinels[13]));
    cfg.downloads.qbittorrent_pass = Some(SecretValue::new(sentinels[14]));
    cfg.subtitles.opensubtitles_api_key = Some(SecretValue::new(sentinels[15]));
    cfg.subtitles.subdl_api_key = Some(SecretValue::new(sentinels[16]));
    cfg.subtitles.llm_translate_api_key = Some(SecretValue::new(sentinels[17]));

    let debug_text = format!("{cfg:?}");
    for sentinel in sentinels {
        assert!(
            !debug_text.contains(sentinel),
            "Debug output leaked secret '{sentinel}': {debug_text}"
        );
    }
    assert!(debug_text.contains("[REDACTED]"));
}

#[tokio::test]
async fn cli_loads_config_file_with_env_override_and_empty_env_fallback() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_file = tmp.path().join("rustarrr.toml");
    let db_path = tmp.path().join("cfg-db");
    std::fs::write(
        &cfg_file,
        format!(
            "shadow_mode = true\n[database]\npath = \"{}\"\n",
            db_path.display()
        ),
    )
    .expect("write config toml");

    let bin = env!("CARGO_BIN_EXE_rustarrr");
    let out = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .args([
                "--config",
                cfg_file.to_str().expect("utf8 path"),
                "call",
                "library.remove",
                r#"{"titleId":"missing"}"#,
            ])
            .env("RUSTARRR_SHADOW_MODE", "")
            .env("RUSTARRR_DB_URL", "")
            .env("RUSTARRR_DB_PATH", "")
            .output(),
    )
    .await
    .expect("cli timeout")
    .expect("run cli");
    assert!(
        !out.status.success(),
        "shadow_mode=true from TOML must block library.remove even when RUSTARRR_SHADOW_MODE=''"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("RUSTARRR_SHADOW_MODE=true"),
        "expected shadow mode guard error, got: {stderr}"
    );

    let env_override = tokio::time::timeout(
        HANG_GUARD,
        tokio::process::Command::new(bin)
            .args(["health"])
            .env("RUSTARRR_CONFIG", &cfg_file)
            .env("RUSTARRR_SHADOW_MODE", "false")
            .env("RUSTARRR_DB_URL", "")
            .output(),
    )
    .await
    .expect("cli override timeout")
    .expect("run cli override");
    assert!(
        env_override.status.success(),
        "health must succeed with RUSTARRR_CONFIG: {}",
        String::from_utf8_lossy(&env_override.stderr)
    );
}

proptest! {
    #[test]
    fn periodic_loop_state_machine_enforces_single_flight_and_shutdown(
        events in prop::collection::vec(prop_oneof![
            Just(PeriodicLoopEvent::Tick),
            Just(PeriodicLoopEvent::WorkFinished),
            Just(PeriodicLoopEvent::Shutdown),
        ], 1..64)
    ) {
        let mut state = PeriodicLoopState::new();
        let mut running = false;
        let mut stopped = false;

        for ev in events {
            let effects = state.transition(ev);
            if stopped {
                prop_assert!(effects.is_empty());
                prop_assert_eq!(state, PeriodicLoopState::Stopped);
                continue;
            }
            match ev {
                PeriodicLoopEvent::Shutdown => {
                    stopped = true;
                    running = false;
                    prop_assert_eq!(effects, vec![PeriodicLoopEffect::CancelWork]);
                    prop_assert_eq!(state, PeriodicLoopState::Stopped);
                }
                PeriodicLoopEvent::Tick => {
                    if !running {
                        running = true;
                        prop_assert_eq!(effects, vec![PeriodicLoopEffect::RunWork]);
                    } else {
                        prop_assert!(effects.is_empty(), "must never start overlapping tick while running");
                    }
                }
                PeriodicLoopEvent::WorkFinished => {
                    if !running {
                        prop_assert!(effects.is_empty());
                    } else if effects == vec![PeriodicLoopEffect::RunWork] {
                        running = true;
                    } else {
                        prop_assert!(effects.is_empty());
                        running = false;
                    }
                }
            }
        }
    }

    #[test]
    fn auto_import_and_subtitle_trackers_enforce_single_flight_backoff_and_terminality(
        steps in prop::collection::vec(0u8..6, 1..64)
    ) {
        let mut import_tracker = AutoImportTracker::new(3);
        let mut sub_tracker = AutoSubtitleTracker::new(3);
        let mut now = Utc::now();

        for step in steps {
            now += chrono::Duration::seconds(if step % 2 == 0 { 5 } else { 120 });
            let prev_imp = import_tracker.state("dl-1");
            let imp_event = match step % 5 {
                0 => AutoImportEvent::DownloadCompleted { now },
                1 => AutoImportEvent::RetryDue { now },
                2 => AutoImportEvent::ImportSucceeded,
                3 => AutoImportEvent::ImportSkipped,
                _ => AutoImportEvent::ImportFailed { now, reason: "io".to_owned() },
            };
            let imp_effects = import_tracker.transition("dl-1", imp_event.clone());
            match &prev_imp {
                AutoImportState::Importing { attempts } => {
                    prop_assert!(!imp_effects.contains(&AutoImportEffect::StartImport));
                    if matches!(imp_event, AutoImportEvent::ImportFailed { .. }) {
                        if *attempts >= 3 {
                            let is_exhausted = matches!(
                                import_tracker.state("dl-1"),
                                AutoImportState::Exhausted { attempts: 3, .. }
                            );
                            prop_assert!(is_exhausted);
                        } else {
                            let is_backoff = matches!(
                                import_tracker.state("dl-1"),
                                AutoImportState::Backoff { attempts: a, retry_after, .. }
                                    if a == *attempts && retry_after > now
                            );
                            prop_assert!(is_backoff);
                        }
                    }
                }
                AutoImportState::Backoff {
                    attempts,
                    retry_after,
                    ..
                } => {
                    if matches!(
                        imp_event,
                        AutoImportEvent::DownloadCompleted { .. } | AutoImportEvent::RetryDue { .. }
                    ) {
                        if now < *retry_after {
                            prop_assert!(imp_effects.is_empty());
                            prop_assert_eq!(import_tracker.state("dl-1"), prev_imp);
                        } else {
                            prop_assert_eq!(imp_effects, vec![AutoImportEffect::StartImport]);
                            prop_assert_eq!(
                                import_tracker.state("dl-1"),
                                AutoImportState::Importing {
                                    attempts: attempts + 1
                                }
                            );
                        }
                    }
                }
                AutoImportState::Imported | AutoImportState::Exhausted { .. } => {
                    prop_assert!(!imp_effects.contains(&AutoImportEffect::StartImport));
                    prop_assert_eq!(import_tracker.state("dl-1"), prev_imp);
                }
                AutoImportState::Idle => {}
            }

            let prev_sub = sub_tracker.state("mf-1");
            let sub_event = match step % 4 {
                0 => AutoSubtitleEvent::MediaImported { now },
                1 => AutoSubtitleEvent::RetryDue { now },
                2 => AutoSubtitleEvent::CompletedReady,
                _ => AutoSubtitleEvent::CompletedMissing { now, missing_languages: vec!["th".to_owned()] },
            };
            let sub_effects = sub_tracker.transition("mf-1", sub_event.clone());
            match &prev_sub {
                AutoSubtitleState::Running { attempts } => {
                    prop_assert!(!sub_effects.contains(&AutoSubtitleEffect::RunSubtitles));
                    if matches!(sub_event, AutoSubtitleEvent::CompletedMissing { .. }) {
                        if *attempts >= 3 {
                            let is_exhausted = matches!(
                                sub_tracker.state("mf-1"),
                                AutoSubtitleState::Exhausted { attempts: 3, .. }
                            );
                            prop_assert!(is_exhausted);
                        } else {
                            let is_retry = matches!(
                                sub_tracker.state("mf-1"),
                                AutoSubtitleState::MissingRetry { attempts: a, retry_after, .. }
                                    if a == *attempts && retry_after > now
                            );
                            prop_assert!(is_retry);
                        }
                    }
                }
                AutoSubtitleState::MissingRetry {
                    attempts,
                    retry_after,
                    ..
                } => {
                    if matches!(
                        sub_event,
                        AutoSubtitleEvent::MediaImported { .. } | AutoSubtitleEvent::RetryDue { .. }
                    ) {
                        if now < *retry_after {
                            prop_assert!(sub_effects.is_empty());
                            prop_assert_eq!(sub_tracker.state("mf-1"), prev_sub);
                        } else {
                            prop_assert_eq!(sub_effects, vec![AutoSubtitleEffect::RunSubtitles]);
                            prop_assert_eq!(
                                sub_tracker.state("mf-1"),
                                AutoSubtitleState::Running {
                                    attempts: attempts + 1
                                }
                            );
                        }
                    }
                }
                AutoSubtitleState::Ready | AutoSubtitleState::Exhausted { .. } => {
                    prop_assert!(!sub_effects.contains(&AutoSubtitleEffect::RunSubtitles));
                    prop_assert_eq!(sub_tracker.state("mf-1"), prev_sub);
                }
                AutoSubtitleState::Pending => {}
            }
        }
    }
}

struct StaticAnimeSource {
    title: TitleMetadata,
}

impl MetadataSource for StaticAnimeSource {
    fn id(&self) -> &str {
        "anilist"
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _query: &'life1 MetadataQuery,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Vec<MetadataMatch>, rustarrr_domain::ExtensionError>,
                > + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn fetch_title<'life0, 'life1, 'async_trait>(
        &'life0 self,
        _ids: &'life1 ExternalIds,
        _kind: DomainMediaKind,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<TitleMetadata, rustarrr_domain::ExtensionError>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let meta = self.title.clone();
        Box::pin(async move { Ok(meta) })
    }
}

#[tokio::test]
async fn library_import_batch_pack_maps_anime_cour_to_tvdb_with_provider_id_tags() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    let pack_dir = dl_root.join("[SubsPlease] Split Cour Chronicle - Cour 2 (1080p)");
    std::fs::create_dir_all(&pack_dir).expect("mkdir pack");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    std::fs::write(
        pack_dir.join("[SubsPlease] Split Cour Chronicle - 01 (1080p).mkv"),
        build_test_mkv(),
    )
    .expect("write ep1");
    std::fs::write(
        pack_dir.join("[SubsPlease] Split Cour Chronicle - 02 (1080p).mkv"),
        build_test_mkv(),
    )
    .expect("write ep2");

    let fribb_router = Router::new().route(
        "/anime-list-full.json",
        get(|| async {
            (
                StatusCode::OK,
                Json(json!([{
                    "type": "TV",
                    "tvdb_id": 424536,
                    "anilist_id": 154587,
                    "season": { "tvdb": 2 },
                    "episode_offset": { "tvdb": 12 }
                }])),
            )
        }),
    );
    let fribb_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fribb");
    let fribb_addr = fribb_listener.local_addr().expect("fribb addr");
    let fribb_handle = tokio::spawn(async move {
        let _ = axum::serve(fribb_listener, fribb_router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let anime_meta = TitleMetadata {
        kind: DomainMediaKind::Anime,
        name: "Split Cour Chronicle".to_owned(),
        year: Some(2025),
        aliases: Vec::new(),
        external_ids: ExternalIds {
            anilist: Some(154587),
            ..ExternalIds::default()
        },
        aired_episode_count: Some(2),
        episodes: vec![
            EpisodeMetadata {
                season_number: 1,
                episode_number: 1,
                absolute_number: Some(1),
                name: Some("Cour 2 Ep 1".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2025, 1, 10),
                canon_status: CanonStatus::Canon,
            },
            EpisodeMetadata {
                season_number: 1,
                episode_number: 2,
                absolute_number: Some(2),
                name: Some("Cour 2 Ep 2".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2025, 1, 17),
                canon_status: CanonStatus::Canon,
            },
        ],
    };
    let fribb = FribbClient::new(
        format!("http://{fribb_addr}/anime-list-full.json"),
        Duration::from_secs(5),
    )
    .expect("fribb client");
    let router = MetadataRouter::new(
        MetadataRouterConfig::empty()
            .with_sources_for(
                DomainMediaKind::Anime,
                vec![Arc::new(StaticAnimeSource { title: anime_meta })],
            )
            .with_fribb(fribb),
        Arc::new(SurrealMetadataCache::new((*store).clone())),
    );

    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(
            vec![lib_root.clone()],
            vec![dl_root.clone()],
        ))
        .with_metadata_router(Arc::new(router))
        .with_jellyfin_provider_id_tags(true);

    store
        .upsert_title(&Title {
            id: "anilist:154587".to_owned(),
            kind: DomainMediaKind::Anime,
            name: "Split Cour Chronicle".to_owned(),
            sort_name: "split cour chronicle".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                anilist: Some(154587),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(2),
            added_at: Utc::now(),
        })
        .await
        .expect("seed anime");

    let out = ctx
        .library_import(LibraryImportInput {
            title_id: "anilist:154587".to_owned(),
            source_path: pack_dir.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .expect("pack import anime cour");

    assert_eq!(out.imported_files.len(), 2);
    let dests: Vec<&str> = out
        .imported_files
        .iter()
        .map(|f| f.destination_path.as_str())
        .collect();
    assert!(
        dests.iter().any(|p| p.ends_with(
            "Split Cour Chronicle [tvdbid-424536]/Season 02/Split Cour Chronicle - S02E13.mkv"
        )),
        "expected TVDB S02E13 with [tvdbid-424536], got {dests:?}"
    );
    assert!(
        dests.iter().any(|p| p.ends_with(
            "Split Cour Chronicle [tvdbid-424536]/Season 02/Split Cour Chronicle - S02E14.mkv"
        )),
        "expected TVDB S02E14 with [tvdbid-424536], got {dests:?}"
    );
    assert!(
        !pack_dir.exists(),
        "MoveAndRemove pack import must prune source dir"
    );

    let movie_src = dl_root.join("NoTag.Film.2025.mkv");
    std::fs::write(&movie_src, build_test_mkv()).expect("write movie");
    let ctx_no_tags = ctx.with_jellyfin_provider_id_tags(false);
    ctx_no_tags
        .library_add(LibraryAddInput {
            title_id: "tmdb:55501".to_owned(),
            kind: MediaKind::Movie,
            name: "NoTag Film".to_owned(),
            year: Some(2025),
            profile_id: None,
            monitored: Some(true),
            seasons: None,
            search_now: None,
        })
        .await
        .expect("add movie");
    let movie_out = ctx_no_tags
        .library_import(LibraryImportInput {
            title_id: "tmdb:55501".to_owned(),
            source_path: movie_src.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .expect("import movie without tags");
    assert!(
        movie_out
            .destination_path
            .ends_with("NoTag Film (2025)/NoTag Film (2025).mkv"),
        "expected no provider tag when disabled, got {}",
        movie_out.destination_path
    );

    fribb_handle.abort();
    ctx.shutdown().await;
}

#[tokio::test]
async fn autonomous_daemon_rss_sync_grabs_best_release_and_shuts_down_cleanly() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    std::fs::create_dir_all(&dl_root).expect("mkdir dl");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]));
    base_ctx.seed_native_defaults().await.expect("seed native");

    let (ctx, _dl_backend) = attach_mock_downloads(base_ctx, dl_root, false).await;
    ctx.library_add(LibraryAddInput {
        title_id: "tmdb:91001".to_owned(),
        kind: MediaKind::Movie,
        name: "Orbital Horizon".to_owned(),
        year: Some(2025),
        profile_id: Some("native-media".to_owned()),
        monitored: Some(true),
        seasons: None,
        search_now: Some(false),
    })
    .await
    .expect("add monitored movie");

    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-rss".to_owned(),
        fail: Arc::new(AtomicBool::new(false)),
        releases: vec![
            IndexerRelease {
                guid: "rss-720".to_owned(),
                indexer_id: "idx-rss".to_owned(),
                title: "Orbital.Horizon.2025.720p.WEB-DL.H264-LOW".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:1111111111111111111111111111111111111111".to_owned(),
                ),
                info_hash: Some("1111111111111111111111111111111111111111".to_owned()),
                size_bytes: Some(1_500_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
            IndexerRelease {
                guid: "rss-1080".to_owned(),
                indexer_id: "idx-rss".to_owned(),
                title: "Orbital.Horizon.2025.1080p.BluRay.x264-BEST".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:2222222222222222222222222222222222222222".to_owned(),
                ),
                info_hash: Some("2222222222222222222222222222222222222222".to_owned()),
                size_bytes: Some(8_500_000_000),
                seeders: Some(80),
                leechers: Some(2),
                published_at: Some(Utc::now()),
                categories: vec![2000],
            },
        ],
    }))
    .await;

    let ctx = Arc::new(ctx);
    let mut sub = ctx.bus().subscribe(None, None);
    let cancel = CancellationToken::new();
    let scheduler = DaemonScheduler::start_with_intervals(
        Arc::clone(&ctx),
        cancel.child_token(),
        SchedulerIntervals {
            download_poll: Duration::from_secs(60),
            rss_or_shadow: Duration::from_millis(50),
            aired_check: Duration::from_secs(60),
            retry_sweep: Duration::from_secs(60),
        },
    );

    let grabbed = tokio::time::timeout(HANG_GUARD, async {
        while let Some(Ok(rec)) = sub.next().await {
            if let DomainEvent::ReleaseGrabbed(payload) = rec.envelope.event {
                return payload;
            }
        }
        panic!("bus ended before release.grabbed");
    })
    .await
    .expect("timeout waiting for autonomous RSS grab");

    assert_eq!(grabbed.title_id, "tmdb:91001");
    assert_eq!(grabbed.release_guid, "rss-1080");

    tokio::time::timeout(HANG_GUARD, scheduler.shutdown())
        .await
        .expect("scheduler shutdown timeout");
    ctx.shutdown().await;
}

#[tokio::test]
async fn autonomous_daemon_shadow_loop_persists_shadow_run_with_zero_grabs() {
    let radarr_router = Router::new().route(
        "/api/v3/history",
        get(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "page": 1,
                    "pageSize": 50,
                    "totalRecords": 1,
                    "records": [{
                        "id": 701,
                        "movieId": 1,
                        "sourceTitle": "Shadow.Signal.2025.1080p.WEB-DL.H264-GRP",
                        "eventType": "grabbed",
                        "date": "2026-12-20T10:00:00Z",
                        "data": {}
                    }]
                })),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind radarr");
    let addr = listener.local_addr().expect("radarr addr");
    let radarr_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, radarr_router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_shadow_mode(true)
        .with_import_sources(ImportConfig {
            radarr: Some(AppEndpointConfig::new(format!("http://{addr}"), "test-key")),
            ..ImportConfig::default()
        });
    ctx.seed_native_defaults().await.expect("seed native");

    store
        .upsert_title(&Title {
            id: "radarr:movie:1".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Shadow Signal".to_owned(),
            sort_name: "shadow signal".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tmdb: Some(88001),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("seed title");

    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-shadow".to_owned(),
        fail: Arc::new(AtomicBool::new(false)),
        releases: vec![IndexerRelease {
            guid: "shadow-rel-1".to_owned(),
            indexer_id: "idx-shadow".to_owned(),
            title: "Shadow.Signal.2025.1080p.WEB-DL.H264-GRP".to_owned(),
            download_url: None,
            magnet_uri: Some(
                "magnet:?xt=urn:btih:3333333333333333333333333333333333333333".to_owned(),
            ),
            info_hash: Some("3333333333333333333333333333333333333333".to_owned()),
            size_bytes: Some(3_000_000_000),
            seeders: Some(25),
            leechers: Some(2),
            published_at: Some(Utc::now()),
            categories: vec![2000],
        }],
    }))
    .await;

    let ctx = Arc::new(ctx);
    let cancel = CancellationToken::new();
    let scheduler = DaemonScheduler::start_with_intervals(
        Arc::clone(&ctx),
        cancel.child_token(),
        SchedulerIntervals {
            download_poll: Duration::from_secs(60),
            rss_or_shadow: Duration::from_millis(50),
            aired_check: Duration::from_secs(60),
            retry_sweep: Duration::from_secs(60),
        },
    );

    tokio::time::timeout(HANG_GUARD, async {
        loop {
            if let Ok(runs) = store.list_shadow_runs(None).await
                && !runs.is_empty()
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("timeout waiting for autonomous shadow run");

    let diff = ctx
        .shadow_diff(ShadowDiffInput::default())
        .await
        .expect("shadow_diff");
    assert!(diff.total_runs >= 1);
    assert!(diff.total_evaluated >= 1);
    assert!(
        store.list_downloads().await.expect("downloads").is_empty(),
        "shadow mode must never issue grabs"
    );

    scheduler.shutdown().await;
    radarr_handle.abort();
    ctx.shutdown().await;
}

#[tokio::test]
async fn autonomous_daemon_auto_imports_single_and_pack_and_drives_auto_subtitles_to_library_ready()
{
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    let sub_cache = tmp.path().join("sub-cache");
    let pack_dir = dl_root.join("Auto.Series.S01.1080p");
    std::fs::create_dir_all(&pack_dir).expect("mkdir pack");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");
    std::fs::create_dir_all(&sub_cache).expect("mkdir cache");

    let single_src = dl_root.join("Auto.Movie.2025.1080p.WEB-DL.mkv");
    std::fs::write(&single_src, build_test_mkv()).expect("write movie");
    std::fs::write(
        pack_dir.join("Auto.Series.S01E01.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("write ep1");
    std::fs::write(
        pack_dir.join("Auto.Series.S01E02.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("write ep2");

    let jf_router = Router::new()
        .route(
            "/Library/Media/Updated",
            axum::routing::post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/Items",
            get(|| async { (StatusCode::OK, Json(json!({ "Items": [] }))) }),
        );
    let jf_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind jf");
    let jf_addr = jf_listener.local_addr().expect("jf addr");
    let jf_handle = tokio::spawn(async move {
        let _ = axum::serve(jf_listener, jf_router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    store
        .upsert_profile(&ProfileRecord {
            id: "auto-subs-profile".to_owned(),
            name: "Auto Subs".to_owned(),
            kind: DomainMediaKind::Movie,
            cutoff_score: 0,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
            config: json!({}),
        })
        .await
        .expect("seed profile");

    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(
            vec![lib_root.clone()],
            vec![dl_root.clone()],
        ))
        .with_media_server(Arc::new(
            JellyfinClient::new(JellyfinConfig::new(format!("http://{jf_addr}"), "jf-key"))
                .expect("jf client"),
        ))
        .with_subtitle_providers(vec![
            Arc::new(MockSubtitleProvider) as Arc<dyn SubtitleProvider>
        ])
        .with_subtitle_cache_dir(sub_cache)
        .with_jellyfin_provider_id_tags(true)
        .with_daemon_config(DaemonSectionConfig {
            enable_scheduler: true,
            rss_interval_secs: 3600,
            shadow_interval_secs: 3600,
            aired_check_interval_secs: 3600,
            auto_import: true,
            auto_subtitles: true,
        });

    store
        .upsert_title(&Title {
            id: "tmdb:50001".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Auto Movie".to_owned(),
            sort_name: "auto movie".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tmdb: Some(50001),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("auto-subs-profile".to_owned()),
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("seed movie");

    store
        .upsert_title(&Title {
            id: "tvdb:60001".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Auto Series".to_owned(),
            sort_name: "auto series".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(60001),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("auto-subs-profile".to_owned()),
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(2),
            added_at: Utc::now(),
        })
        .await
        .expect("seed series");

    let ctx = Arc::new(ctx);
    let mut ready_sub = ctx.bus().subscribe(None, None);
    let cancel = CancellationToken::new();
    let scheduler = DaemonScheduler::start_with_intervals(
        Arc::clone(&ctx),
        cancel.child_token(),
        SchedulerIntervals {
            download_poll: Duration::from_millis(50),
            rss_or_shadow: Duration::from_secs(3600),
            aired_check: Duration::from_secs(3600),
            retry_sweep: Duration::from_secs(60),
        },
    );
    ctx.store_bus().wait_for_subscribers(3).await;

    let movie_dl_item = DownloadItem {
        id: "dl-auto-movie".to_owned(),
        protocol: DownloadProtocol::RealDebrid,
        name: "Auto.Movie.2025.1080p.WEB-DL".to_owned(),
        state: DownloadState::Completed,
        progress_bps: 10_000,
        total_bytes: 1024,
        downloaded_bytes: 1024,
        output_path: Some(single_src.to_string_lossy().into_owned()),
        error: None,
    };
    store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: movie_dl_item.clone(),
                imported: false,
                external_id: Some("rd-1".to_owned()),
                orchestrator_state: Some("completed".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("seed movie dl");
    store
        .link_download_target(
            "dl-auto-movie",
            &MediaTarget::Title {
                id: "tmdb:50001".to_owned(),
            },
        )
        .await
        .expect("link movie dl");
    ctx.publish_event(DomainEvent::DownloadCompleted(
        rustarrr_app::schema::DownloadCompletedPayload {
            download_id: "dl-auto-movie".to_owned(),
            title_id: Some("tmdb:50001".to_owned()),
            protocol: rustarrr_app::schema::DownloadProtocol::RealDebrid,
            output_path: single_src.to_string_lossy().into_owned(),
            total_bytes: 1024,
        },
    ))
    .await
    .expect("emit movie completed");

    let pack_dl_item = DownloadItem {
        id: "dl-auto-pack".to_owned(),
        protocol: DownloadProtocol::BitTorrent,
        name: "Auto.Series.S01.1080p".to_owned(),
        state: DownloadState::Completed,
        progress_bps: 10_000,
        total_bytes: 2048,
        downloaded_bytes: 2048,
        output_path: Some(pack_dir.to_string_lossy().into_owned()),
        error: None,
    };
    store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: pack_dl_item,
                imported: false,
                external_id: Some("bt-1".to_owned()),
                orchestrator_state: Some("completed".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("seed pack dl");
    store
        .link_download_target(
            "dl-auto-pack",
            &MediaTarget::Title {
                id: "tvdb:60001".to_owned(),
            },
        )
        .await
        .expect("link pack dl");
    ctx.publish_event(DomainEvent::DownloadCompleted(
        rustarrr_app::schema::DownloadCompletedPayload {
            download_id: "dl-auto-pack".to_owned(),
            title_id: Some("tvdb:60001".to_owned()),
            protocol: rustarrr_app::schema::DownloadProtocol::BitTorrent,
            output_path: pack_dir.to_string_lossy().into_owned(),
            total_bytes: 2048,
        },
    ))
    .await
    .expect("emit pack completed");

    let ready_paths = tokio::time::timeout(HANG_GUARD, async {
        let mut ready = BTreeSet::new();
        while let Some(Ok(rec)) = ready_sub.next().await {
            if let DomainEvent::LibraryReady(payload) = rec.envelope.event {
                assert!(payload.verified_languages.contains(&"en".to_owned()));
                assert!(payload.verified_languages.contains(&"th".to_owned()));
                ready.insert(payload.path);
                if ready.len() == 3 {
                    return ready;
                }
            }
        }
        ready
    })
    .await
    .expect("timeout waiting for 3 library.ready events");

    assert_eq!(ready_paths.len(), 3);
    assert!(
        ready_paths
            .iter()
            .any(|p| p.ends_with("Auto Movie (2025) [tmdbid-50001]/Auto Movie (2025).mkv")),
        "expected movie with [tmdbid-50001], got {ready_paths:?}"
    );
    assert!(
        ready_paths
            .iter()
            .any(|p| p.ends_with("Auto Series [tvdbid-60001]/Season 01/Auto Series - S01E01.mkv")),
        "expected S01E01 with [tvdbid-60001], got {ready_paths:?}"
    );
    assert!(
        ready_paths
            .iter()
            .any(|p| p.ends_with("Auto Series [tvdbid-60001]/Season 01/Auto Series - S01E02.mkv")),
        "expected S01E02 with [tvdbid-60001], got {ready_paths:?}"
    );

    scheduler.shutdown().await;
    jf_handle.abort();
    ctx.shutdown().await;
}

#[tokio::test]
async fn aired_episode_monitor_emits_deduped_event_and_triggers_search_grab() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    std::fs::create_dir_all(&dl_root).expect("mkdir dl");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(
            vec![lib_root.clone()],
            vec![dl_root.clone()],
        ));
    base_ctx.seed_native_defaults().await.expect("seed native");

    let (ctx, _dl_backend) = attach_mock_downloads(base_ctx, dl_root, false).await;
    store
        .upsert_title(&Title {
            id: "tvdb:70001".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Aired Monitor Show".to_owned(),
            sort_name: "aired monitor show".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(70001),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(2),
            added_at: Utc::now(),
        })
        .await
        .expect("seed series");
    store
        .upsert_season(&Season {
            id: "tvdb:70001-s01".to_owned(),
            title_id: "tvdb:70001".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed season");
    store
        .upsert_episode(
            "tvdb:70001-s01",
            &Episode {
                id: "ep-aired-missing".to_owned(),
                title_id: "tvdb:70001".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: None,
                name: Some("Pilot".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 20),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("seed ep1");
    store
        .upsert_episode(
            "tvdb:70001-s01",
            &Episode {
                id: "ep-future".to_owned(),
                title_id: "tvdb:70001".to_owned(),
                season_number: 1,
                episode_number: 2,
                absolute_number: None,
                name: Some("Future".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 30),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("seed ep2");

    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-aired".to_owned(),
        fail: Arc::new(AtomicBool::new(false)),
        releases: vec![IndexerRelease {
            guid: "aired-s01e01".to_owned(),
            indexer_id: "idx-aired".to_owned(),
            title: "Aired.Monitor.Show.S01E01.1080p.WEB-DL.H265-GRP".to_owned(),
            download_url: None,
            magnet_uri: Some(
                "magnet:?xt=urn:btih:4444444444444444444444444444444444444444".to_owned(),
            ),
            info_hash: Some("4444444444444444444444444444444444444444".to_owned()),
            size_bytes: Some(1_200_000_000),
            seeders: Some(30),
            leechers: Some(2),
            published_at: Some(Utc::now()),
            categories: vec![5000],
        }],
    }))
    .await;

    let today = NaiveDate::from_ymd_opt(2026, 12, 23).expect("date");
    let first = run_aired_episode_check_once(&ctx, today)
        .await
        .expect("first aired check");
    assert_eq!(first.newly_emitted_episodes, vec!["ep-aired-missing"]);
    assert_eq!(first.grabbed_download_ids.len(), 1);

    let second = run_aired_episode_check_once(&ctx, today)
        .await
        .expect("second aired check");
    assert!(
        second.newly_emitted_episodes.is_empty(),
        "episode.aired must never be re-emitted once durably recorded"
    );
    assert!(second.grabbed_download_ids.is_empty());

    let events = store.events_after(0).await.expect("events");
    let aired_events: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == "episode.aired")
        .collect();
    assert_eq!(aired_events.len(), 1);
    assert_eq!(
        aired_events[0].entity_id.as_deref(),
        Some("ep-aired-missing")
    );
    assert_eq!(aired_events[0].payload["searchStarted"], json!(true));

    ctx.shutdown().await;
}

#[tokio::test]
async fn daemon_reconciles_pending_subtitles_after_restart_and_prevents_overlapping_grabs() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("restart-db");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    let sub_cache = tmp.path().join("sub-cache");
    std::fs::create_dir_all(&dl_root).expect("mkdir dl");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");
    std::fs::create_dir_all(&sub_cache).expect("mkdir cache");

    let src_movie = dl_root.join("Restart.Film.2026.1080p.WEB-DL.mkv");
    std::fs::write(&src_movie, build_test_mkv()).expect("write mkv");

    {
        let store = Arc::new(Store::connect_surrealkv(&db_path).await.expect("open db"));
        store
            .upsert_profile(&ProfileRecord {
                id: "restart-subs".to_owned(),
                name: "Restart Subs".to_owned(),
                kind: DomainMediaKind::Movie,
                cutoff_score: 0,
                upgrade_allowed: true,
                required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
                config: json!({}),
            })
            .await
            .expect("seed profile");
        let ctx = AppContext::from_store(Arc::clone(&store), true)
            .await
            .expect("ctx")
            .with_import_roots(ImportRoots::new(
                vec![lib_root.clone()],
                vec![dl_root.clone()],
            ));
        ctx.library_add(LibraryAddInput {
            title_id: "tmdb:81001".to_owned(),
            kind: MediaKind::Movie,
            name: "Restart Film".to_owned(),
            year: Some(2026),
            profile_id: Some("restart-subs".to_owned()),
            monitored: Some(true),
            seasons: None,
            search_now: Some(false),
        })
        .await
        .expect("add movie");
        ctx.library_import(LibraryImportInput {
            title_id: "tmdb:81001".to_owned(),
            source_path: src_movie.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .expect("import before restart");
        ctx.shutdown().await;
        drop(ctx);
        let _ = Arc::try_unwrap(store).ok().unwrap().shutdown().await;
    }

    let reopened = Arc::new(Store::connect_surrealkv(&db_path).await.expect("reopen db"));
    let restarted_ctx = Arc::new(
        AppContext::from_store(Arc::clone(&reopened), true)
            .await
            .expect("restarted ctx")
            .with_import_roots(ImportRoots::new(
                vec![lib_root.clone()],
                vec![dl_root.clone()],
            ))
            .with_subtitle_providers(vec![
                Arc::new(MockSubtitleProvider) as Arc<dyn SubtitleProvider>
            ])
            .with_subtitle_cache_dir(sub_cache),
    );
    let mut ready_sub = restarted_ctx.bus().subscribe(None, None);
    let cancel = CancellationToken::new();
    let scheduler = DaemonScheduler::start_with_intervals(
        Arc::clone(&restarted_ctx),
        cancel.child_token(),
        SchedulerIntervals {
            download_poll: Duration::from_secs(60),
            rss_or_shadow: Duration::from_secs(60),
            aired_check: Duration::from_secs(60),
            retry_sweep: Duration::from_secs(60),
        },
    );

    let ready_event = tokio::time::timeout(HANG_GUARD, async {
        while let Some(Ok(rec)) = ready_sub.next().await {
            if let DomainEvent::LibraryReady(payload) = rec.envelope.event {
                return payload;
            }
        }
        panic!("bus ended before library.ready after restart");
    })
    .await
    .expect("restart subtitle reconciliation must emit library.ready");
    assert_eq!(ready_event.title_id, "tmdb:81001");
    scheduler.shutdown().await;
    restarted_ctx.shutdown().await;

    let shadow_store = Arc::new(Store::connect_memory().await.expect("shadow store"));
    let shadow_base = AppContext::from_store(Arc::clone(&shadow_store), false)
        .await
        .expect("shadow ctx")
        .with_import_roots(ImportRoots::new(
            vec![lib_root.clone()],
            vec![dl_root.clone()],
        ));
    shadow_base
        .seed_native_defaults()
        .await
        .expect("seed native");
    let (active_aired_ctx, _dl_shadow) =
        attach_mock_downloads(shadow_base, dl_root.clone(), false).await;
    shadow_store
        .upsert_title(&Title {
            id: "tvdb:82000".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Shadow Recovery Show".to_owned(),
            sort_name: "shadow recovery show".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(82000),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(1),
            added_at: Utc::now(),
        })
        .await
        .expect("seed shadow show");
    shadow_store
        .upsert_season(&Season {
            id: "tvdb:82000-s01".to_owned(),
            title_id: "tvdb:82000".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed shadow season");
    shadow_store
        .upsert_episode(
            "tvdb:82000-s01",
            &Episode {
                id: "ep-shadow-1".to_owned(),
                title_id: "tvdb:82000".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: None,
                name: Some("Pilot".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 1),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("seed shadow ep");
    active_aired_ctx
        .register_indexer(Arc::new(MockIndexer {
            id: "idx-shadow-recovery".to_owned(),
            fail: Arc::new(AtomicBool::new(false)),
            releases: vec![IndexerRelease {
                guid: "shadow-rec-rel-1".to_owned(),
                indexer_id: "idx-shadow-recovery".to_owned(),
                title: "Shadow.Recovery.Show.S01E01.1080p.WEB-DL.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:4444444444444444444444444444444444444444".to_owned(),
                ),
                info_hash: Some("4444444444444444444444444444444444444444".to_owned()),
                size_bytes: Some(1_400_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![5000],
            }],
        }))
        .await;

    let today = NaiveDate::from_ymd_opt(2026, 12, 23).expect("today");
    let shadow_only_ctx = active_aired_ctx.with_shadow_mode(true);
    let shadow_aired = run_aired_episode_check_once(&shadow_only_ctx, today)
        .await
        .expect("shadow aired check");
    assert_eq!(shadow_aired.newly_emitted_episodes, vec!["ep-shadow-1"]);
    assert!(shadow_aired.grabbed_download_ids.is_empty());
    let aired_events = shadow_store.events_after(0).await.expect("shadow events");
    let shadow_event = aired_events
        .iter()
        .find(|e| e.event_type == "episode.aired" && e.entity_id.as_deref() == Some("ep-shadow-1"))
        .expect("episode.aired persisted");
    assert_eq!(
        shadow_event.payload["searchStarted"],
        serde_json::json!(false)
    );

    let active_aired_only = run_aired_episode_check_once(&active_aired_ctx, today)
        .await
        .expect("isolated active aired check");
    assert!(
        active_aired_only.newly_emitted_episodes.is_empty(),
        "episode.aired must stay deduped after shadow scan"
    );
    assert_eq!(
        active_aired_only.grabbed_download_ids.len(),
        1,
        "aired monitor itself must acquire once leaving shadow mode"
    );
    active_aired_ctx.shutdown().await;

    struct ContentionIndexer {
        id: String,
        releases: Vec<IndexerRelease>,
        search_entered: Arc<tokio::sync::Notify>,
        release_search: Arc<tokio::sync::Notify>,
        hold_search: Arc<AtomicBool>,
    }

    impl rustarrr_domain::Indexer for ContentionIndexer {
        fn id(&self) -> &str {
            &self.id
        }

        fn search<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _query: &'life1 rustarrr_domain::IndexerQuery,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<Vec<IndexerRelease>, rustarrr_domain::ExtensionError>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            let search_entered = Arc::clone(&self.search_entered);
            let release_search = Arc::clone(&self.release_search);
            let hold_search = Arc::clone(&self.hold_search);
            let releases = self.releases.clone();
            Box::pin(async move {
                if hold_search.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    search_entered.notify_one();
                    release_search.notified().await;
                }
                Ok(releases)
            })
        }

        fn feed<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<Vec<IndexerRelease>, rustarrr_domain::ExtensionError>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            let releases = self.releases.clone();
            Box::pin(async move { Ok(releases) })
        }

        fn test<'life0, 'async_trait>(
            &'life0 self,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<(), rustarrr_domain::ExtensionError>>
                    + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async { Ok(()) })
        }
    }

    let race_store = Arc::new(Store::connect_memory().await.expect("race store"));
    let base = AppContext::from_store(Arc::clone(&race_store), false)
        .await
        .expect("race ctx")
        .with_import_roots(ImportRoots::new(
            vec![lib_root.clone()],
            vec![dl_root.clone()],
        ));
    base.seed_native_defaults().await.expect("seed native");
    let (race_ctx, _dl) = attach_mock_downloads(base, dl_root.clone(), false).await;
    race_store
        .upsert_title(&Title {
            id: "tvdb:82001".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Concurrent Guard Show".to_owned(),
            sort_name: "concurrent guard show".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(82001),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: Some(lib_root.to_string_lossy().into_owned()),
            aired_episode_count: Some(1),
            added_at: Utc::now(),
        })
        .await
        .expect("seed show");
    race_store
        .upsert_season(&Season {
            id: "tvdb:82001-s01".to_owned(),
            title_id: "tvdb:82001".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed season");
    race_store
        .upsert_episode(
            "tvdb:82001-s01",
            &Episode {
                id: "ep-race-1".to_owned(),
                title_id: "tvdb:82001".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: None,
                name: Some("Ep 1".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 1),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("seed ep");
    let search_entered = Arc::new(tokio::sync::Notify::new());
    let release_search = Arc::new(tokio::sync::Notify::new());
    let hold_search = Arc::new(AtomicBool::new(true));
    let race_ctx = Arc::new(race_ctx);
    race_ctx
        .register_indexer(Arc::new(ContentionIndexer {
            id: "idx-race".to_owned(),
            search_entered: Arc::clone(&search_entered),
            release_search: Arc::clone(&release_search),
            hold_search,
            releases: vec![IndexerRelease {
                guid: "race-rel-1".to_owned(),
                indexer_id: "idx-race".to_owned(),
                title: "Concurrent.Guard.Show.S01E01.1080p.WEB-DL.H265-GRP".to_owned(),
                download_url: None,
                magnet_uri: Some(
                    "magnet:?xt=urn:btih:5555555555555555555555555555555555555555".to_owned(),
                ),
                info_hash: Some("5555555555555555555555555555555555555555".to_owned()),
                size_bytes: Some(1_400_000_000),
                seeders: Some(20),
                leechers: Some(1),
                published_at: Some(Utc::now()),
                categories: vec![5000],
            }],
        }))
        .await;

    let aired_ctx = Arc::clone(&race_ctx);
    let aired_task =
        tokio::spawn(async move { run_aired_episode_check_once(&aired_ctx, today).await });
    tokio::time::timeout(HANG_GUARD, search_entered.notified())
        .await
        .expect("aired worker must enter search while holding target reservation");

    let rss_res = tokio::time::timeout(HANG_GUARD, run_rss_sync_once(&race_ctx))
        .await
        .expect("RSS sync must complete without hanging while aired search is held")
        .expect("rss");
    assert!(
        rss_res.grabbed_download_ids.is_empty(),
        "RSS must be blocked by target reservation even while 0 downloads are persisted"
    );
    assert!(
        race_store
            .list_downloads()
            .await
            .expect("pre-release dls")
            .is_empty(),
        "no download may be persisted before aired worker releases search"
    );

    release_search.notify_one();
    let aired_res = tokio::time::timeout(HANG_GUARD, aired_task)
        .await
        .expect("aired task completion")
        .expect("aired task join")
        .expect("aired");
    assert_eq!(aired_res.newly_emitted_episodes, vec!["ep-race-1"]);
    assert_eq!(
        aired_res.grabbed_download_ids.len(),
        1,
        "aired worker holding the reservation must complete the single grab"
    );

    let downloads = race_store.list_downloads().await.expect("downloads");
    assert_eq!(downloads.len(), 1);
    let mut completed_dl = downloads[0].clone();
    completed_dl.state = DownloadState::Completed;
    race_store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: completed_dl,
                imported: false,
                external_id: None,
                orchestrator_state: Some("completed".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("mark completed unimported");

    let second_rss = run_rss_sync_once(&race_ctx).await.expect("second rss");
    let second_aired = run_aired_episode_check_once(&race_ctx, today)
        .await
        .expect("second aired");
    assert!(
        second_rss.grabbed_download_ids.is_empty() && second_aired.grabbed_download_ids.is_empty(),
        "completed unimported download must block duplicate grabs"
    );

    race_ctx.shutdown().await;

    let backoff_store = Arc::new(Store::connect_memory().await.expect("backoff store"));
    let backoff_base = AppContext::from_store(Arc::clone(&backoff_store), false)
        .await
        .expect("backoff ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]));
    backoff_base.seed_native_defaults().await.expect("seed");
    let (backoff_ctx, _dl_bo) = attach_mock_downloads(backoff_base, dl_root, false).await;
    backoff_store
        .upsert_title(&Title {
            id: "tvdb:82002".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Backed Off Show".to_owned(),
            sort_name: "backed off show".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(82002),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: None,
            aired_episode_count: Some(1),
            added_at: Utc::now(),
        })
        .await
        .expect("seed backoff show");
    backoff_store
        .upsert_season(&Season {
            id: "tvdb:82002-s01".to_owned(),
            title_id: "tvdb:82002".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed backoff season");
    backoff_store
        .upsert_episode(
            "tvdb:82002-s01",
            &Episode {
                id: "ep-backoff-1".to_owned(),
                title_id: "tvdb:82002".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: None,
                name: Some("Ep 1".to_owned()),
                air_date: NaiveDate::from_ymd_opt(2026, 12, 1),
                monitored: true,
                canon_status: CanonStatus::Canon,
            },
        )
        .await
        .expect("seed backoff ep");
    backoff_ctx
        .register_indexer(Arc::new(MockIndexer {
            id: "idx-backed-off".to_owned(),
            fail: Arc::new(AtomicBool::new(true)),
            releases: Vec::new(),
        }))
        .await;
    let _ = backoff_ctx
        .download_releases(rustarrr_app::schema::DownloadReleasesInput {
            title_id: "tvdb:82002".to_owned(),
            season: Some(1),
            episode: Some(1),
            include_rejected: Some(true),
        })
        .await
        .expect("prime indexer backoff");

    let bo_aired = run_aired_episode_check_once(&backoff_ctx, today)
        .await
        .expect("backoff aired check");
    assert_eq!(bo_aired.newly_emitted_episodes, vec!["ep-backoff-1"]);
    assert!(bo_aired.grabbed_download_ids.is_empty());
    let bo_events = backoff_store.events_after(0).await.expect("backoff events");
    let bo_event = bo_events
        .iter()
        .find(|e| e.event_type == "episode.aired" && e.entity_id.as_deref() == Some("ep-backoff-1"))
        .expect("backoff episode.aired persisted");
    assert_eq!(
        bo_event.payload["searchStarted"],
        serde_json::json!(false),
        "all-backed-off indexers must record searchStarted=false"
    );

    backoff_ctx.shutdown().await;
}

#[tokio::test]
async fn ambiguous_movie_dir_and_unresolved_pack_files_reject_without_marking_imported() {
    let tmp = TempDir::new().expect("tempdir");
    let dl_root = tmp.path().join("downloads");
    let lib_root = tmp.path().join("library");
    let movie_dir = dl_root.join("Ambiguous.Movie.2026");
    let bad_pack_dir = dl_root.join("Partial.Pack.S01");
    let overlap_pack_dir = dl_root.join("Overlap.Pack.S01");
    std::fs::create_dir_all(&movie_dir).expect("mkdir movie");
    std::fs::create_dir_all(&bad_pack_dir).expect("mkdir pack");
    std::fs::create_dir_all(&overlap_pack_dir).expect("mkdir overlap pack");
    std::fs::create_dir_all(&lib_root).expect("mkdir lib");

    std::fs::write(movie_dir.join("01_bonus_extra.mkv"), build_test_mkv()).expect("bonus");
    std::fs::write(movie_dir.join("02_main_feature.mkv"), build_test_mkv()).expect("feature");
    std::fs::write(
        bad_pack_dir.join("Partial.Pack.S02E01.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("ep1");
    std::fs::write(
        bad_pack_dir.join("unparseable_clip_xyz.mkv"),
        build_test_mkv(),
    )
    .expect("unparseable");
    std::fs::write(
        overlap_pack_dir.join("Partial.Pack.S02E01-E02.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("ep1-2");
    std::fs::write(
        overlap_pack_dir.join("Partial.Pack.S02E02.1080p.WEB-DL.mkv"),
        build_test_mkv(),
    )
    .expect("ep2 dup");

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root]));

    ctx.library_add(LibraryAddInput {
        title_id: "tmdb:83001".to_owned(),
        kind: MediaKind::Movie,
        name: "Ambiguous Movie".to_owned(),
        year: Some(2026),
        profile_id: None,
        monitored: Some(true),
        seasons: None,
        search_now: Some(false),
    })
    .await
    .expect("add movie");
    ctx.library_add(LibraryAddInput {
        title_id: "tvdb:83002".to_owned(),
        kind: MediaKind::Series,
        name: "Partial Pack".to_owned(),
        year: Some(2026),
        profile_id: None,
        monitored: Some(true),
        seasons: None,
        search_now: Some(false),
    })
    .await
    .expect("add series");

    store
        .upsert_download_checkpoint_atomic(
            &DownloadCheckpoint {
                item: DownloadItem {
                    id: "dl-ambig-movie".to_owned(),
                    protocol: DownloadProtocol::BitTorrent,
                    name: "Ambiguous.Movie.2026".to_owned(),
                    state: DownloadState::Completed,
                    progress_bps: 10_000,
                    total_bytes: 2048,
                    downloaded_bytes: 2048,
                    output_path: Some(movie_dir.to_string_lossy().into_owned()),
                    error: None,
                },
                imported: false,
                external_id: None,
                orchestrator_state: Some("completed".to_owned()),
                failure_cause: None,
                request: None,
                rerouted_from: None,
            },
            None,
            None,
        )
        .await
        .expect("seed ambig movie dl");
    store
        .link_download_target(
            "dl-ambig-movie",
            &MediaTarget::Title {
                id: "tmdb:83001".to_owned(),
            },
        )
        .await
        .expect("link ambig movie");

    let movie_err = auto_import_download(&ctx, "dl-ambig-movie")
        .await
        .expect_err("ambiguous movie directory must be rejected");
    assert!(movie_err.contains("ambiguous"));
    assert!(
        !store
            .get_download_checkpoint("dl-ambig-movie")
            .await
            .expect("cp")
            .expect("cp exists")
            .imported
    );

    let seasons_before = store
        .list_seasons_for_title("tvdb:83002")
        .await
        .expect("seasons before");
    let episodes_before = store
        .list_episodes_for_title("tvdb:83002")
        .await
        .expect("episodes before");

    let pack_err = ctx
        .library_import(LibraryImportInput {
            title_id: "tvdb:83002".to_owned(),
            source_path: bad_pack_dir.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .expect_err("pack with unresolved video file must be rejected before finalizing");
    assert!(format!("{pack_err:?}").contains("unresolved"));
    assert!(
        store
            .list_media_files_for_title("tvdb:83002")
            .await
            .expect("mfs")
            .is_empty()
    );
    assert_eq!(
        store
            .list_seasons_for_title("tvdb:83002")
            .await
            .expect("seasons")
            .len(),
        seasons_before.len(),
        "rejected unresolved pack must not persist new seasons"
    );
    assert_eq!(
        store
            .list_episodes_for_title("tvdb:83002")
            .await
            .expect("episodes")
            .len(),
        episodes_before.len(),
        "rejected unresolved pack must not persist new episodes"
    );

    let overlap_err = ctx
        .library_import(LibraryImportInput {
            title_id: "tvdb:83002".to_owned(),
            source_path: overlap_pack_dir.to_string_lossy().into_owned(),
            season: None,
            episode: None,
            hardlink: Some(false),
        })
        .await
        .expect_err("pack with overlapping multi-episode target S02E02 must be rejected");
    assert!(format!("{overlap_err:?}").contains("duplicate episode targets"));
    assert_eq!(
        store
            .list_seasons_for_title("tvdb:83002")
            .await
            .expect("seasons")
            .len(),
        seasons_before.len(),
        "rejected overlapping pack must not persist new seasons"
    );
    assert_eq!(
        store
            .list_episodes_for_title("tvdb:83002")
            .await
            .expect("episodes")
            .len(),
        episodes_before.len(),
        "rejected overlapping pack must not persist new episodes"
    );

    ctx.shutdown().await;
}
