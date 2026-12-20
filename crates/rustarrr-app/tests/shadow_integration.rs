use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use acid_cat_core::{Outcome, Session};
use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr_app::surfaces::TARGET_API;
use rustarrr_app::{
    AppContext, AppEndpointConfig, DivergenceKind, ShadowAppScope, ShadowCycleConfig, build_app,
    run_shadow_cycle,
};
use rustarrr_domain::{CanonStatus, Episode, ExternalIds, MediaKind, Season, Title};
use rustarrr_indexers::{BackoffPolicy, IndexerManager, TorznabConfig, TorznabIndexer};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, QualityProfile, QualityProfileItem,
    RulePackSpec, compile_rule_pack,
};
use rustarrr_store::{ProfileRecord, RulePackRecord, Store};
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

async fn spawn_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve mock");
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn shadow_mode_evaluates_feeds_aired_guard_and_policy_with_zero_grabs_and_durable_diff() {
    let write_or_grab_hits = Arc::new(AtomicUsize::new(0));

    let torznab_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed">
  <channel>
    <title>Mock Torznab Feed</title>
    <item>
      <title>Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb</title>
      <guid>guid-movie-match</guid>
      <link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link>
      <size>4200000000</size>
      <torznab:attr name="seeders" value="50"/>
    </item>
    <item>
      <title>[SubsPlease] Starlight Blade - 15 (1080p) [DEADBEEF].mkv</title>
      <guid>guid-anime-unaired</guid>
      <link>magnet:?xt=urn:btih:1111111111111111111111111111111111111111</link>
      <size>1400000000</size>
      <torznab:attr name="seeders" value="80"/>
    </item>
    <item>
      <title>[BadSub] Starlight Blade - 03 (1080p) [JPSub].mkv</title>
      <guid>guid-anime-jpsub</guid>
      <link>magnet:?xt=urn:btih:2222222222222222222222222222222222222222</link>
      <size>1200000000</size>
      <torznab:attr name="seeders" value="40"/>
    </item>
    <item>
      <title>[SubsPlease] Starlight Blade - 04 (1080p) [CAFEBABE].mkv</title>
      <guid>guid-anime-extra-good</guid>
      <link>magnet:?xt=urn:btih:3333333333333333333333333333333333333333</link>
      <size>1350000000</size>
      <torznab:attr name="seeders" value="65"/>
    </item>
  </channel>
</rss>"#;

    let (torznab_url, h_torz) = spawn_router(
        Router::new()
            .route(
                "/api",
                get({
                    let body = torznab_xml.to_owned();
                    move || {
                        let body = body.clone();
                        async move {
                            (
                                [(axum::http::header::CONTENT_TYPE, "application/rss+xml")],
                                body,
                            )
                        }
                    }
                }),
            )
            .fallback({
                let hits = write_or_grab_hits.clone();
                move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::FORBIDDEN
                    }
                }
            }),
    )
    .await;

    let (radarr_url, h_radarr) = spawn_router(
        Router::new()
            .route(
                "/api/v3/history",
                get(|| async {
                    Json(json!({
                        "page": 1,
                        "pageSize": 50,
                        "totalRecords": 1,
                        "records": [
                            {
                                "id": 1,
                                "movieId": 10,
                                "sourceTitle": "Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb",
                                "eventType": "grabbed",
                                "date": "2026-11-15T10:00:00Z",
                                "customFormatScore": 150,
                                "customFormats": [{ "id": 1, "name": "Preferred Group" }],
                                "languages": [{ "id": 1, "name": "English" }]
                            }
                        ]
                    }))
                }),
            )
            .fallback({
                let hits = write_or_grab_hits.clone();
                move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::METHOD_NOT_ALLOWED
                    }
                }
            }),
    )
    .await;

    let (sonarr_url, h_sonarr) = spawn_router(
        Router::new()
            .route(
                "/api/v3/history",
                get(|| async {
                    Json(json!({
                        "page": 1,
                        "pageSize": 50,
                        "totalRecords": 2,
                        "records": [
                            {
                                "id": 2,
                                "seriesId": 20,
                                "sourceTitle": "[SubsPlease] Starlight Blade - 15 (1080p) [DEADBEEF].mkv",
                                "eventType": "grabbed",
                                "date": "2026-11-15T11:00:00Z",
                                "customFormatScore": 0,
                                "customFormats": [],
                                "languages": [{ "id": 8, "name": "Japanese" }]
                            },
                            {
                                "id": 3,
                                "seriesId": 20,
                                "episodeId": 203,
                                "sourceTitle": "[BadSub] Starlight Blade - 03 (1080p) [JPSub].mkv",
                                "eventType": "grabbed",
                                "date": "2026-11-15T11:30:00Z",
                                "customFormatScore": -10000,
                                "customFormats": [{ "id": 2, "name": "Japanese Sub Only" }],
                                "languages": [{ "id": 8, "name": "Japanese" }]
                            }
                        ]
                    }))
                }),
            )
            .fallback({
                let hits = write_or_grab_hits.clone();
                move || {
                    let hits = hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::METHOD_NOT_ALLOWED
                    }
                }
            }),
    )
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("shadow-kv");
    let store = Store::connect_surrealkv(&db_path)
        .await
        .expect("open surrealkv");

    let movie_policy = QualityProfile {
        name: "Movie 1080p".to_owned(),
        upgrade_allowed: true,
        cutoff_name: Some("Bluray-1080p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: 500,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("WEBDL-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p", true),
        ],
        format_scores: BTreeMap::from([("Preferred Group".to_owned(), 150)]),
    };
    store
        .upsert_profile(&ProfileRecord {
            id: "radarr:profile:1".to_owned(),
            name: movie_policy.name.clone(),
            kind: MediaKind::Movie,
            cutoff_score: 500,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned()],
            config: json!({ "policy_profile": movie_policy }),
        })
        .await
        .expect("upsert movie profile");

    let anime_policy = QualityProfile {
        name: "Anime 1080p".to_owned(),
        upgrade_allowed: true,
        cutoff_name: Some("Bluray-1080p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: 500,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("HDTV-1080p", true),
            QualityProfileItem::leaf("WEBDL-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p", true),
        ],
        format_scores: BTreeMap::from([("Japanese Sub Only".to_owned(), -10_000)]),
    };
    store
        .upsert_profile(&ProfileRecord {
            id: "sonarr:profile:2".to_owned(),
            name: anime_policy.name.clone(),
            kind: MediaKind::Anime,
            cutoff_score: 500,
            upgrade_allowed: true,
            required_subtitle_languages: vec!["en".to_owned(), "th".to_owned()],
            config: json!({ "policy_profile": anime_policy }),
        })
        .await
        .expect("upsert anime profile");

    let radarr_pack = compile_rule_pack(&RulePackSpec {
        id: "imported_radarr_cfs".to_owned(),
        name: "Imported Radarr CFs".to_owned(),
        version: "1".to_owned(),
        dialect: AppDialect::Radarr,
        custom_formats: vec![CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "Preferred Group".to_owned(),
            specifications: vec![CfSpecification {
                name: "NTb".to_owned(),
                implementation: "ReleaseGroupSpecification".to_owned(),
                negate: false,
                required: true,
                fields: BTreeMap::from([("value".to_owned(), json!("^NTb$"))]),
            }],
        }],
        default_scores: BTreeMap::new(),
    })
    .expect("compile radarr pack");

    let sonarr_pack = compile_rule_pack(&RulePackSpec {
        id: "imported_sonarr_cfs".to_owned(),
        name: "Imported Sonarr CFs".to_owned(),
        version: "1".to_owned(),
        dialect: AppDialect::Sonarr,
        custom_formats: vec![CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "Japanese Sub Only".to_owned(),
            specifications: vec![CfSpecification {
                name: "JPSub".to_owned(),
                implementation: "ReleaseTitleSpecification".to_owned(),
                negate: false,
                required: true,
                fields: BTreeMap::from([("value".to_owned(), json!("\\bJPSub\\b"))]),
            }],
        }],
        default_scores: BTreeMap::new(),
    })
    .expect("compile sonarr pack");

    for pack in [radarr_pack, sonarr_pack] {
        store
            .upsert_rule_pack(&RulePackRecord {
                id: pack.id,
                name: pack.name,
                version: pack.version,
                enabled: true,
                rego_source: pack.rego_source,
                updated_at: Utc::now(),
            })
            .await
            .expect("upsert rule pack");
    }

    store
        .upsert_title(&Title {
            id: "radarr:movie:10".to_owned(),
            kind: MediaKind::Movie,
            name: "Stellar Echo".to_owned(),
            sort_name: "stellar echo".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("radarr:profile:1".to_owned()),
            root_path: Some("/media/movies".to_owned()),
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("upsert movie");

    store
        .upsert_title(&Title {
            id: "sonarr:series:20".to_owned(),
            kind: MediaKind::Anime,
            name: "Starlight Blade".to_owned(),
            sort_name: "starlight blade".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("sonarr:profile:2".to_owned()),
            root_path: Some("/media/anime".to_owned()),
            aired_episode_count: Some(12),
            added_at: Utc::now(),
        })
        .await
        .expect("upsert anime");

    store
        .upsert_season(&Season {
            id: "sonarr:season:20:1".to_owned(),
            title_id: "sonarr:series:20".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("upsert season");

    for ep_num in 1..=12u32 {
        store
            .upsert_episode(
                "sonarr:season:20:1",
                &Episode {
                    id: format!("sonarr:episode:{}", 200 + ep_num),
                    title_id: "sonarr:series:20".to_owned(),
                    season_number: 1,
                    episode_number: ep_num,
                    absolute_number: Some(ep_num),
                    name: Some(format!("Episode {ep_num}")),
                    air_date: NaiveDate::from_ymd_opt(2026, 10, ep_num),
                    monitored: true,
                    canon_status: CanonStatus::Canon,
                },
            )
            .await
            .expect("upsert episode");
    }

    let torz = TorznabIndexer::new(TorznabConfig::new(
        "mock-torznab",
        format!("{torznab_url}/api"),
    ))
    .expect("build torznab");
    let mut manager = IndexerManager::new(BackoffPolicy::default(), Duration::from_secs(5));
    manager.register(Arc::new(torz));

    let fixed_now = Utc.with_ymd_and_hms(2026, 11, 15, 12, 0, 0).unwrap();
    let cycle = run_shadow_cycle(
        &store,
        Some(&manager),
        &ShadowCycleConfig {
            run_id: Some("shadow-test-run-1".to_owned()),
            app: ShadowAppScope::All,
            radarr_history_source: Some(AppEndpointConfig::new(&radarr_url, "r-key")),
            sonarr_history_source: Some(AppEndpointConfig::new(&sonarr_url, "s-key")),
            now: Some(fixed_now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("run shadow cycle");

    assert_eq!(cycle.grabs_issued, 0);
    assert_eq!(write_or_grab_hits.load(Ordering::SeqCst), 0);
    assert_eq!(cycle.run.candidates_evaluated, 4);
    assert_eq!(cycle.run.matches, 1);
    assert_eq!(cycle.run.divergences, 3);
    assert_eq!(cycle.divergences.len(), 3);

    let kinds: Vec<DivergenceKind> = cycle
        .evaluations
        .iter()
        .map(|e| e.divergence_kind)
        .collect();
    assert!(kinds.contains(&DivergenceKind::Match));
    assert!(kinds.contains(&DivergenceKind::AiredGuardRejected));
    assert!(kinds.contains(&DivergenceKind::LegacyGrabbedRustarrrRejected));
    assert!(kinds.contains(&DivergenceKind::RustarrrAcceptedLegacyNotGrabbed));

    let first_div_id = cycle.divergences[0].id.clone();
    store.shutdown().await.expect("shutdown store");

    let reopened = Arc::new(
        Store::connect_surrealkv(&db_path)
            .await
            .expect("reopen surrealkv"),
    );

    let links = reopened
        .shadow_divergence_graph_links(&first_div_id)
        .await
        .expect("query graph links");
    assert_eq!(links.run_ids, vec!["shadow-test-run-1".to_owned()]);
    assert!(
        !links.target_refs.is_empty(),
        "divergence must link to title/episode"
    );
    assert!(
        !links.release_ids.is_empty(),
        "divergence must link to release"
    );

    let app = build_app().expect("build app");
    let ctx = Arc::new(AppContext::new().with_store(reopened));
    let session = Session::open(&app, TARGET_API, ctx);
    let cancel = CancellationToken::new();

    let diff_outcome = session
        .invoke(
            "shadow.diff",
            json!({ "runId": "shadow-test-run-1" }),
            &cancel,
        )
        .await;
    match diff_outcome {
        Outcome::Value(val) => {
            assert_eq!(val["totalRuns"], json!(1));
            assert_eq!(val["totalEvaluated"], json!(4));
            assert_eq!(val["totalMatches"], json!(1));
            assert_eq!(val["totalDivergences"], json!(3));
            assert_eq!(val["byKind"]["aired_guard_rejected"], json!(1));
            assert_eq!(val["byKind"]["legacy_grabbed_rustarrr_rejected"], json!(1));
            assert_eq!(
                val["byKind"]["rustarrr_accepted_legacy_not_grabbed"],
                json!(1)
            );
            assert_eq!(val["divergences"].as_array().unwrap().len(), 3);
        }
        other => panic!("expected shadow.diff Outcome::Value, got {other:?}"),
    }

    let missing_outcome = session
        .invoke("shadow.diff", json!({ "runId": "no-such-run" }), &cancel)
        .await;
    assert!(
        matches!(missing_outcome, Outcome::Failure(ref v) if v["_tag"] == "RunNotFound"),
        "expected tagged RunNotFound failure, got {missing_outcome:?}"
    );
    session.close();

    for h in [h_torz, h_radarr, h_sonarr] {
        h.abort();
    }
}
