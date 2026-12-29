use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use acid_cat_core::{Outcome, Session};
use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use chrono::{NaiveDate, TimeZone, Utc};
use rustarrr::schema::{ShadowDiffFailure, ShadowDiffInput};
use rustarrr::surfaces::TARGET_API;
use rustarrr::{
    AppContext, AppEndpointConfig, DivergenceKind, LegacyAction, LegacyDecision, ShadowAppScope,
    ShadowCycleConfig, build_app, run_shadow_cycle,
};
use rustarrr_domain::{
    CanonStatus, Episode, ExternalIds, IndexerRelease, MediaKind, Season, Title,
};
use rustarrr_indexers::{BackoffPolicy, IndexerManager, TorznabConfig, TorznabIndexer};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, QualityProfile, QualityProfileItem,
    RulePackSpec, compile_rule_pack,
};
use rustarrr_store::{
    ProfileRecord, RulePackRecord, ShadowDivergenceRecord, ShadowRunRecord, Store,
};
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
      <guid>https://tracker.test/dl/passkey12345/file.torrent</guid>
      <link>https://user:pass@tracker.invalid/dl/torzpathpasskey/1?apikey=torzsecret123</link>
      <size>4200000000</size>
      <torznab:attr name="seeders" value="50"/>
    </item>
    <item>
      <title>[SubsPlease] Starlight Blade - 15 (1080p) [DEADBEEF].mkv</title>
      <guid>guid-anime-unaired</guid>
      <link>magnet:?xt=urn:btih:1111111111111111111111111111111111111111&amp;dn=Starlight.Blade.15&amp;tr=https%3A%2F%2Fu%3Apw%40tracker.invalid%2Fannounce%2Ftrpathpasskey99%3Fpasskey%3Dmagsecret999&amp;xs=https%3A%2F%2Fu%3Apw%40xs.invalid%2Fdl%2Fxspathpasskey99%2Ffile.torrent&amp;as=https%3A%2F%2Fu%3Apw%40as.invalid%2Fdl%2Faspathpasskey99%2Ffile.torrent</link>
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

    let (failing_torznab_url, h_fail_torz) = spawn_router(Router::new().route(
        "/api",
        get(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "upstream failed at https://u:s@broken.invalid/feed?apikey=leakme",
            )
        }),
    ))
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
                                "languages": [{ "id": 1, "name": "English" }],
                                "data": {
                                    "indexer": "mock-torznab",
                                    "size": "4200000000"
                                }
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
                        "totalRecords": 4,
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
                            },
                            {
                                "id": 4,
                                "seriesId": 20,
                                "episodeId": 201,
                                "sourceTitle": "[SubsPlease] Starlight Blade - S01E01-E02 (1080p).mkv",
                                "eventType": "grabbed",
                                "date": "2026-11-15T11:40:00Z",
                                "customFormatScore": 0,
                                "customFormats": [],
                                "languages": [{ "id": 8, "name": "Japanese" }]
                            },
                            {
                                "id": 5,
                                "seriesId": 20,
                                "episodeId": 202,
                                "sourceTitle": "[SubsPlease] Starlight Blade - S01E01-E02 (1080p).mkv",
                                "eventType": "grabbed",
                                "date": "2026-11-15T11:40:01Z",
                                "customFormatScore": 0,
                                "customFormats": [],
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
    let failing_torz = TorznabIndexer::new(TorznabConfig::new(
        "broken-torznab",
        format!("{failing_torznab_url}/api"),
    ))
    .expect("build failing torznab");
    let mut manager = IndexerManager::new(BackoffPolicy::default(), Duration::from_secs(5));
    manager.register(Arc::new(torz));
    manager.register(Arc::new(failing_torz));

    let fixed_now = Utc.with_ymd_and_hms(2026, 11, 15, 12, 0, 0).unwrap();
    let duplicate_title_second_indexer = IndexerRelease {
        guid: "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&xs=https://user:pass@example.test/secret&tr=https://u:p@t.invalid/ann?passkey=magguidsecret".to_owned(),
        indexer_id: "secondary-indexer".to_owned(),
        title: "Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb".to_owned(),
        download_url: Some(
            "https://u2:p2@second.invalid/dl/dlpathpasskey77/get?passkey=secpass456".to_owned(),
        ),
        magnet_uri: None,
        info_hash: None,
        size_bytes: Some(4_300_000_000),
        seeders: Some(25),
        leechers: Some(2),
        published_at: Some(fixed_now),
        categories: vec![2000],
    };

    let cycle = run_shadow_cycle(
        &store,
        Some(&manager),
        &ShadowCycleConfig {
            run_id: Some("shadow-test-run-1".to_owned()),
            app: ShadowAppScope::All,
            radarr_history_source: Some(AppEndpointConfig::new(&radarr_url, "r-key")),
            sonarr_history_source: Some(AppEndpointConfig::new(&sonarr_url, "s-key")),
            feed_releases: vec![duplicate_title_second_indexer],
            now: Some(fixed_now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("run shadow cycle");

    assert_eq!(write_or_grab_hits.load(Ordering::SeqCst), 0);
    assert_eq!(cycle.run.feed_indexers_ok, 1);
    assert_eq!(cycle.run.feed_indexers_failed, 1);
    assert_eq!(cycle.run.feed_errors.len(), 1);
    assert!(
        cycle.run.feed_errors[0].contains("broken-torznab"),
        "failing indexer must be reported: {:?}",
        cycle.run.feed_errors
    );
    assert!(!cycle.run.feed_errors[0].contains("leakme"));
    assert_eq!(cycle.run.feed_candidates_evaluated, 5);
    assert_eq!(cycle.run.history_replay_candidates_evaluated, 2);
    assert_eq!(cycle.run.candidates_evaluated, 7);
    assert_eq!(cycle.run.matches, 3);
    assert_eq!(cycle.run.divergences, 4);
    assert_eq!(cycle.divergences.len(), 4);

    let multi_ep_targets: Vec<Option<&str>> = cycle
        .evaluations
        .iter()
        .filter(|e| e.release_title.contains("S01E01-E02"))
        .map(|e| e.target_id.as_deref())
        .collect();
    assert_eq!(
        multi_ep_targets.len(),
        2,
        "distinct episodes sharing a multi-episode pack must be evaluated independently"
    );
    assert!(multi_ep_targets.contains(&Some("sonarr:episode:201")));
    assert!(multi_ep_targets.contains(&Some("sonarr:episode:202")));

    let movie_evals: Vec<_> = cycle
        .evaluations
        .iter()
        .filter(|e| e.app == "radarr")
        .collect();
    assert_eq!(
        movie_evals.len(),
        2,
        "two distinct movie releases sharing a title from different indexers must both be evaluated"
    );
    let torz_eval = movie_evals
        .iter()
        .find(|e| {
            e.release_id
                .as_deref()
                .is_some_and(|id| id.contains("mock-torznab"))
        })
        .expect("mock-torznab movie evaluation");
    assert_eq!(
        torz_eval.legacy_action,
        LegacyAction::Grabbed,
        "exact (indexer, size) match must receive legacy grab attribution even when second in vec"
    );
    assert_eq!(torz_eval.divergence_kind, DivergenceKind::Match);
    let secondary_eval = movie_evals
        .iter()
        .find(|e| {
            e.release_id
                .as_deref()
                .is_some_and(|id| id.contains("secondary-indexer"))
        })
        .expect("secondary-indexer movie evaluation");
    assert_eq!(secondary_eval.legacy_action, LegacyAction::NotGrabbed);
    assert_eq!(
        secondary_eval.divergence_kind,
        DivergenceKind::RustarrrAcceptedLegacyNotGrabbed
    );

    let mut persisted_guids = Vec::new();
    for eval in &movie_evals {
        let rel_id = eval.release_id.as_deref().expect("release_id");
        let persisted_rel = store
            .get_release(rel_id)
            .await
            .expect("get_release")
            .expect("persisted release");
        persisted_guids.push(persisted_rel.guid.clone());
        let hex_suffix = persisted_rel
            .guid
            .strip_prefix("redacted-guid:sha256:")
            .unwrap_or_else(|| {
                panic!(
                    "URL/magnet guid must be an opaque sha256 digest: {}",
                    persisted_rel.guid
                )
            });
        assert_eq!(
            hex_suffix.len(),
            32,
            "opaque guid digest must be 32 hex chars: {}",
            persisted_rel.guid
        );
        assert!(
            hex_suffix.bytes().all(|b| b.is_ascii_hexdigit()),
            "opaque guid digest must be hex: {}",
            persisted_rel.guid
        );
        assert!(
            persisted_rel.download_url.is_none(),
            "shadow persistence must omit download_url: {:?}",
            persisted_rel.download_url
        );
        let serialized = serde_json::to_string(&persisted_rel).expect("serialize release");
        assert!(
            !serialized.contains("passkey12345"),
            "leaked path passkey: {serialized}"
        );
        assert!(
            !serialized.contains("torzpathpasskey"),
            "leaked torznab download_url path passkey: {serialized}"
        );
        assert!(
            !serialized.contains("dlpathpasskey77"),
            "leaked secondary download_url path passkey: {serialized}"
        );
        assert!(
            !serialized.contains("tracker.test"),
            "leaked guid host/path: {serialized}"
        );
        assert!(
            !serialized.contains("tracker.invalid"),
            "leaked torznab download_url host: {serialized}"
        );
        assert!(
            !serialized.contains("second.invalid"),
            "leaked secondary download_url host: {serialized}"
        );
        assert!(
            !serialized.contains("example.test"),
            "leaked magnet xs host: {serialized}"
        );
        assert!(
            !serialized.contains("secret"),
            "leaked secret token: {serialized}"
        );
        assert!(
            !serialized.contains("magguidsecret"),
            "leaked magnet guid passkey: {serialized}"
        );
        assert!(
            !serialized.contains("torzsecret123"),
            "leaked torznab apikey: {serialized}"
        );
        assert!(
            !serialized.contains("secpass456"),
            "leaked secondary passkey: {serialized}"
        );
        assert!(
            !serialized.contains("user:pass"),
            "leaked userinfo: {serialized}"
        );
        assert!(
            !serialized.contains("u2:p2@"),
            "leaked userinfo: {serialized}"
        );
    }
    assert_ne!(persisted_guids[0], persisted_guids[1]);

    let ambig_cycle = run_shadow_cycle(
        &store,
        None,
        &ShadowCycleConfig {
            run_id: Some("shadow-ambiguous-run".to_owned()),
            app: ShadowAppScope::Radarr,
            use_stored_history: false,
            feed_releases: vec![
                IndexerRelease {
                    guid: "ambig-1".to_owned(),
                    indexer_id: "idx-a".to_owned(),
                    title: "Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(4_200_000_000),
                    seeders: Some(10),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![2000],
                },
                IndexerRelease {
                    guid: "ambig-2".to_owned(),
                    indexer_id: "idx-b".to_owned(),
                    title: "Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(4_200_000_000),
                    seeders: Some(10),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![2000],
                },
            ],
            legacy_decisions: vec![LegacyDecision {
                app: "radarr".to_owned(),
                release_title: "Stellar.Echo.2025.1080p.WEB-DL.DDP5.1.H265-NTb".to_owned(),
                action: LegacyAction::Grabbed,
                title_id: Some("radarr:movie:10".to_owned()),
                episode_id: None,
                custom_format_score: Some(150),
                occurred_at: Some(fixed_now),
                event_id: Some("ambig-evt-1".to_owned()),
                size_bytes: None,
                indexer_id: None,
            }],
            now: Some(fixed_now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("run ambiguous cycle");
    assert_eq!(
        ambig_cycle.evaluations.len(),
        1,
        "tied ambiguous candidates must not emit extra feed evaluations: {:?}",
        ambig_cycle.evaluations
    );
    assert_eq!(
        ambig_cycle.evaluations[0].divergence_kind,
        DivergenceKind::AmbiguousLegacyMatch
    );
    assert_eq!(ambig_cycle.divergences.len(), 1);
    assert_eq!(ambig_cycle.run.candidates_evaluated, 1);
    assert_eq!(ambig_cycle.run.matches, 0);
    assert_eq!(ambig_cycle.run.divergences, 1);
    assert_eq!(ambig_cycle.by_kind.get("ambiguous_legacy_match"), Some(&1));
    assert_eq!(
        ambig_cycle
            .by_kind
            .get("rustarrr_accepted_legacy_not_grabbed"),
        None,
        "tied ambiguous grab must not inflate RustarrrAcceptedLegacyNotGrabbed: {:?}",
        ambig_cycle.by_kind
    );
    let unaired_rel_id = cycle
        .evaluations
        .iter()
        .find(|e| e.divergence_kind == DivergenceKind::AiredGuardRejected)
        .and_then(|e| e.release_id.as_deref())
        .expect("unaired release_id");
    let persisted_unaired = store
        .get_release(unaired_rel_id)
        .await
        .expect("get_release")
        .expect("persisted unaired release");
    assert!(
        persisted_unaired.download_url.is_none(),
        "shadow persistence must omit download_url: {:?}",
        persisted_unaired.download_url
    );
    let persisted_magnet = persisted_unaired
        .magnet_uri
        .as_deref()
        .expect("persisted magnet_uri");
    let parsed_magnet = url::Url::parse(persisted_magnet).expect("parse persisted magnet_uri");
    assert_eq!(parsed_magnet.scheme(), "magnet");
    let magnet_params: Vec<(String, String)> = parsed_magnet
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(
        magnet_params.len(),
        2,
        "sanitized magnet_uri must retain only xt and dn: {magnet_params:?}"
    );
    assert!(
        magnet_params
            .iter()
            .any(|(k, v)| k == "xt" && v == "urn:btih:1111111111111111111111111111111111111111"),
        "missing xt in sanitized magnet_uri: {magnet_params:?}"
    );
    assert!(
        magnet_params
            .iter()
            .any(|(k, v)| k == "dn" && v == "Starlight.Blade.15"),
        "missing dn in sanitized magnet_uri: {magnet_params:?}"
    );
    let unaired_json = serde_json::to_string(&persisted_unaired).expect("serialize");
    for leaked in [
        "magsecret999",
        "trpathpasskey99",
        "xspathpasskey99",
        "aspathpasskey99",
        "tracker.invalid",
        "xs.invalid",
        "as.invalid",
    ] {
        assert!(
            !unaired_json.contains(leaked),
            "leaked magnet credential '{leaked}': {unaired_json}"
        );
    }

    let bad_run = ShadowRunRecord {
        id: "shadow-atomic-rollback-test".to_owned(),
        app: "radarr".to_owned(),
        started_at: fixed_now,
        completed_at: fixed_now,
        candidates_evaluated: 2,
        matches: 0,
        divergences: 2,
        feed_indexers_ok: 1,
        feed_indexers_failed: 0,
        feed_errors: Vec::new(),
        feed_candidates_evaluated: 2,
        history_replay_candidates_evaluated: 0,
        summary: json!({}),
    };
    let valid_div = ShadowDivergenceRecord {
        id: "rollback-div-1".to_owned(),
        run_id: bad_run.id.clone(),
        app: "radarr".to_owned(),
        target_kind: "title".to_owned(),
        target_id: Some("radarr:movie:10".to_owned()),
        release_id: None,
        release_title: "Rollback.Test.1".to_owned(),
        rustarrr_decision: "rejected".to_owned(),
        legacy_action: "grabbed".to_owned(),
        divergence_kind: "legacy_grabbed_rustarrr_rejected".to_owned(),
        improvement_reason: None,
        score: 0,
        matched_rules: Vec::new(),
        rejections: vec!["test".to_owned()],
        recorded_at: fixed_now,
    };
    let invalid_div = ShadowDivergenceRecord {
        id: "rollback-div-2".to_owned(),
        run_id: "mismatched-run-id".to_owned(),
        ..valid_div.clone()
    };
    assert!(
        store
            .record_shadow_run_atomic(&bad_run, &[valid_div, invalid_div])
            .await
            .is_err(),
        "mismatched divergence run_id must abort atomic transaction"
    );
    let runs_after_rollback = store.list_shadow_runs(None).await.expect("list runs");
    assert!(
        !runs_after_rollback
            .iter()
            .any(|r| r.id == "shadow-atomic-rollback-test"),
        "aborted transaction must roll back shadow_run"
    );
    let divs_after_rollback = store
        .list_shadow_divergences(Some("shadow-atomic-rollback-test"), None, None)
        .await
        .expect("list divs");
    assert!(
        divs_after_rollback.is_empty(),
        "aborted transaction must roll back earlier shadow_divergence"
    );

    let overwrite_run = ShadowRunRecord {
        id: "shadow-overwrite-run".to_owned(),
        app: "radarr".to_owned(),
        started_at: fixed_now,
        completed_at: fixed_now,
        candidates_evaluated: 2,
        matches: 0,
        divergences: 2,
        feed_indexers_ok: 1,
        feed_indexers_failed: 0,
        feed_errors: Vec::new(),
        feed_candidates_evaluated: 2,
        history_replay_candidates_evaluated: 0,
        summary: json!({}),
    };
    let ov_div_1 = ShadowDivergenceRecord {
        id: "overwrite-div-1".to_owned(),
        run_id: overwrite_run.id.clone(),
        app: "radarr".to_owned(),
        target_kind: "title".to_owned(),
        target_id: Some("radarr:movie:10".to_owned()),
        release_id: None,
        release_title: "Overwrite.Stale.1".to_owned(),
        rustarrr_decision: "rejected".to_owned(),
        legacy_action: "grabbed".to_owned(),
        divergence_kind: "legacy_grabbed_rustarrr_rejected".to_owned(),
        improvement_reason: None,
        score: 0,
        matched_rules: Vec::new(),
        rejections: vec!["stale".to_owned()],
        recorded_at: fixed_now,
    };
    let ov_div_2 = ShadowDivergenceRecord {
        id: "overwrite-div-2".to_owned(),
        release_title: "Overwrite.Stale.2".to_owned(),
        ..ov_div_1.clone()
    };
    store
        .record_shadow_run_atomic(&overwrite_run, &[ov_div_1, ov_div_2])
        .await
        .expect("initial 2-divergence run");
    assert_eq!(
        store
            .list_shadow_divergences(Some("shadow-overwrite-run"), None, None)
            .await
            .expect("list before overwrite")
            .len(),
        2
    );
    let clean_overwrite_run = ShadowRunRecord {
        matches: 2,
        divergences: 0,
        ..overwrite_run
    };
    store
        .record_shadow_run_atomic(&clean_overwrite_run, &[])
        .await
        .expect("overwrite with 0 divergences");
    assert!(
        store
            .list_shadow_divergences(Some("shadow-overwrite-run"), None, None)
            .await
            .expect("list after overwrite")
            .is_empty(),
        "overwriting run_id with 0 divergences must purge stale divergences"
    );

    let first_div_id = cycle.divergences[0].id.clone();
    store.shutdown().await.expect("shutdown store");

    let cli_output = Command::new(env!("CARGO_BIN_EXE_rustarrr"))
        .args(["shadow", "diff", "--runId", "shadow-test-run-1"])
        .env_remove("RUSTARRR_DB_URL")
        .env("RUSTARRR_DB_PATH", &db_path)
        .output()
        .expect("run rustarrr CLI against RUSTARRR_DB_PATH");
    assert!(
        !cli_output.status.success(),
        "shadow.diff must not be exposed on the public CLI"
    );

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
    let ctx = Arc::new(
        AppContext::from_store(reopened, true)
            .await
            .expect("app context"),
    );
    let session = Session::open(&app, TARGET_API, Arc::clone(&ctx));
    let cancel = CancellationToken::new();
    let hidden_outcome = session.invoke("shadow.diff", json!({}), &cancel).await;
    assert!(
        matches!(hidden_outcome, Outcome::CallFailure(_)),
        "shadow.diff must not be exposed on the public catalog, got {hidden_outcome:?}"
    );
    session.close();

    let val = ctx
        .shadow_diff(ShadowDiffInput {
            run_id: Some("shadow-test-run-1".to_owned()),
            app: None,
            limit: None,
        })
        .await
        .expect("internal shadow_diff query");
    assert_eq!(val.total_runs, 1);
    assert_eq!(val.total_evaluated, 7);
    assert_eq!(val.total_matches, 3);
    assert_eq!(val.total_divergences, 4);
    assert_eq!(val.total_feed_evaluated, 5);
    assert_eq!(val.total_history_replay_evaluated, 2);
    assert_eq!(val.total_feed_indexers_ok, 1);
    assert_eq!(val.total_feed_indexers_failed, 1);
    assert_eq!(val.by_kind.get("aired_guard_rejected").copied(), Some(1));
    assert_eq!(
        val.by_kind.get("legacy_grabbed_rustarrr_rejected").copied(),
        Some(1)
    );
    assert_eq!(
        val.by_kind
            .get("rustarrr_accepted_legacy_not_grabbed")
            .copied(),
        Some(2)
    );
    assert_eq!(val.divergences.len(), 4);

    let filtered = ctx
        .shadow_diff(ShadowDiffInput {
            run_id: Some("shadow-test-run-1".to_owned()),
            app: Some("sonarr".to_owned()),
            limit: Some(1),
        })
        .await
        .expect("filtered internal shadow_diff query");
    assert_eq!(filtered.total_runs, 1);
    assert_eq!(filtered.total_evaluated, 5);
    assert_eq!(filtered.total_matches, 2);
    assert_eq!(filtered.total_divergences, 3);
    assert_eq!(
        filtered.by_kind.get("aired_guard_rejected").copied(),
        Some(1)
    );
    assert_eq!(
        filtered
            .by_kind
            .get("legacy_grabbed_rustarrr_rejected")
            .copied(),
        Some(1)
    );
    assert_eq!(
        filtered
            .by_kind
            .get("rustarrr_accepted_legacy_not_grabbed")
            .copied(),
        Some(1)
    );
    assert_eq!(
        filtered.divergences.len(),
        1,
        "limit must paginate returned divergences without distorting filtered totals or byKind"
    );
    assert_eq!(filtered.divergences[0].app, "sonarr");

    let missing_outcome = ctx
        .shadow_diff(ShadowDiffInput {
            run_id: Some("no-such-run".to_owned()),
            app: None,
            limit: None,
        })
        .await;
    assert!(
        matches!(missing_outcome, Err(ShadowDiffFailure::RunNotFound { .. })),
        "expected RunNotFound failure, got {missing_outcome:?}"
    );

    for h in [h_torz, h_fail_torz, h_radarr, h_sonarr] {
        h.abort();
    }
}

#[tokio::test]
async fn shadow_mode_classifies_intentional_improvements_and_batches_evaluations() {
    let store = Store::connect_memory().await.expect("store");
    let ctx = AppContext::from_store(Arc::new(store.clone()), false)
        .await
        .expect("ctx");
    ctx.seed_native_defaults()
        .await
        .expect("seed native defaults");

    let fixed_now = Utc.with_ymd_and_hms(2026, 12, 21, 12, 0, 0).unwrap();
    let imported_earlier = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();

    store
        .upsert_title(&Title {
            id: "movie-dv".to_owned(),
            kind: MediaKind::Movie,
            name: "Probed Signal".to_owned(),
            sort_name: "probed signal".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("native-media".to_owned()),
            root_path: Some("/media/movies".to_owned()),
            aired_episode_count: None,
            added_at: imported_earlier,
        })
        .await
        .expect("upsert movie");

    store
        .upsert_media_file(
            &rustarrr_store::MediaTarget::Title {
                id: "movie-dv".to_owned(),
            },
            &rustarrr_domain::MediaFile {
                id: "mf-probed-signal".to_owned(),
                path: "/media/movies/Probed Signal (2025)/Probed Signal (2025).mkv".to_owned(),
                size_bytes: 20_000_000_000,
                crc32: None,
                jellyfin_item_id: None,
                probe: rustarrr_domain::MediaProbeSummary {
                    container: Some("matroska".to_owned()),
                    video_codec: Some("hevc".to_owned()),
                    width: Some(3840),
                    height: Some(2160),
                    hdr_format: Some("Dolby Vision".to_owned()),
                    duration_secs: Some(7200),
                    audio_streams: vec![rustarrr_domain::AudioStreamInfo {
                        index: 1,
                        codec: "truehd atmos".to_owned(),
                        language: Some("eng".to_owned()),
                        channels: Some(8),
                    }],
                    subtitle_streams: Vec::new(),
                },
                imported_at: imported_earlier,
            },
            &["en".to_owned()],
            true,
        )
        .await
        .expect("upsert probed file");

    store
        .upsert_title(&Title {
            id: "anime-outcome".to_owned(),
            kind: MediaKind::Anime,
            name: "Skyline Knights".to_owned(),
            sort_name: "skyline knights".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("native-anime".to_owned()),
            root_path: Some("/media/anime".to_owned()),
            aired_episode_count: Some(24),
            added_at: imported_earlier,
        })
        .await
        .expect("upsert anime");

    for s in 1..=2u32 {
        let sid = format!("anime-outcome-s{s:02}");
        store
            .upsert_season(&Season {
                id: sid.clone(),
                title_id: "anime-outcome".to_owned(),
                season_number: s,
                monitored: true,
            })
            .await
            .expect("upsert season");
        for ep in 1..=12u32 {
            store
                .upsert_episode(
                    &sid,
                    &Episode {
                        id: format!("anime-outcome-s{s:02}e{ep:02}"),
                        title_id: "anime-outcome".to_owned(),
                        season_number: s,
                        episode_number: ep,
                        absolute_number: Some((s - 1) * 12 + ep),
                        name: Some(format!("Ep {ep}")),
                        air_date: NaiveDate::from_ymd_opt(2025, s, ep),
                        monitored: true,
                        canon_status: CanonStatus::Canon,
                    },
                )
                .await
                .expect("upsert ep");
        }
    }

    let cycle = run_shadow_cycle(
        &store,
        None,
        &ShadowCycleConfig {
            run_id: Some("shadow-outcome-run".to_owned()),
            app: ShadowAppScope::All,
            use_stored_history: false,
            feed_releases: vec![
                IndexerRelease {
                    guid: "rel-downgrade".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "Probed.Signal.2025.1080p.WEB-DL.H264-GRP".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(4_000_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![2000],
                },
                IndexerRelease {
                    guid: "rel-honest-src".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "[RandomGroup] Skyline Knights - S01E01 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "rel-clean-rego".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "[SubsPlease] Skyline Knights - S01E02 (1080p) Japanese Sub.mkv"
                        .to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "rel-multi-season".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "[SubsPlease] Skyline Knights S01-S02 (1080p)".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(24_000_000_000),
                    seeders: Some(40),
                    leechers: Some(2),
                    published_at: Some(fixed_now),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "rel-bad-payload".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "[SubsPlease] Skyline Knights - S01E03 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: None,
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(fixed_now),
                    categories: vec![5070],
                },
            ],
            legacy_decisions: vec![
                LegacyDecision {
                    app: "radarr".to_owned(),
                    release_title: "Probed.Signal.2025.1080p.WEB-DL.H264-GRP".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("movie-dv".to_owned()),
                    episode_id: None,
                    custom_format_score: None,
                    occurred_at: Some(fixed_now),
                    event_id: Some("ev-1".to_owned()),
                    size_bytes: Some(4_000_000_000),
                    indexer_id: Some("idx-1".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[RandomGroup] Skyline Knights - S01E01 (1080p).mkv".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("anime-outcome".to_owned()),
                    episode_id: Some("anime-outcome-s01e01".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(fixed_now),
                    event_id: Some("ev-2".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("idx-1".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[SubsPlease] Skyline Knights - S01E02 (1080p) Japanese Sub.mkv"
                        .to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("anime-outcome".to_owned()),
                    episode_id: Some("anime-outcome-s01e02".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(fixed_now),
                    event_id: Some("ev-3".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("idx-1".to_owned()),
                },
                LegacyDecision {
                    app: "sonarr".to_owned(),
                    release_title: "[SubsPlease] Skyline Knights - S01E03 (1080p).mkv".to_owned(),
                    action: LegacyAction::Grabbed,
                    title_id: Some("anime-outcome".to_owned()),
                    episode_id: Some("anime-outcome-s01e03".to_owned()),
                    custom_format_score: None,
                    occurred_at: Some(fixed_now),
                    event_id: Some("ev-4".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    indexer_id: Some("idx-1".to_owned()),
                },
            ],
            candidate_torrent_bytes: BTreeMap::from([(
                "rel-bad-payload".to_owned(),
                b"d4:infod5:filesld6:lengthi1024e4:pathl11:install.exeeee4:name11:malware_pkg12:piece lengthi16384e6:pieces20:12345678901234567890ee".to_vec(),
            )]),
            now: Some(fixed_now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("run outcome shadow cycle");

    assert_eq!(cycle.evaluations.len(), 5);
    assert_eq!(cycle.total_intentional_improvements, 5);
    assert_eq!(cycle.total_regressions, 0);
    assert_eq!(
        cycle.by_improvement_reason.get("mediaprobe_ground_truth"),
        Some(&1),
        "reasons: {:?}",
        cycle.by_improvement_reason
    );
    assert_eq!(
        cycle.by_improvement_reason.get("honest_anime_source"),
        Some(&1),
        "reasons: {:?}",
        cycle.by_improvement_reason
    );
    assert_eq!(
        cycle.by_improvement_reason.get("clean_rego_rejection"),
        Some(&1),
        "reasons: {:?}",
        cycle.by_improvement_reason
    );
    assert_eq!(
        cycle.by_improvement_reason.get("multi_season_pack"),
        Some(&1),
        "reasons: {:?}",
        cycle.by_improvement_reason
    );
    assert_eq!(
        cycle.by_improvement_reason.get("payload_rejected"),
        Some(&1),
        "reasons: {:?}",
        cycle.by_improvement_reason
    );

    let report =
        rustarrr::shadow::build_shadow_diff_report(&store, Some("shadow-outcome-run"), None, None)
            .await
            .expect("build diff report");
    assert_eq!(report.total_divergences, 5);
    assert_eq!(report.total_intentional_improvements, 5);
    assert_eq!(report.total_regressions, 0);
    assert!(
        report
            .divergences
            .iter()
            .all(|d| d.improvement_reason.is_some()),
        "persisted divergences must retain improvement_reason: {:?}",
        report.divergences
    );

    let persisted_movie_evals = store
        .list_releases_for_target(&rustarrr_store::MediaTarget::Title {
            id: "movie-dv".to_owned(),
        })
        .await
        .expect("list batched movie evaluations");
    assert_eq!(persisted_movie_evals.len(), 1);
    let persisted_pack_evals = store
        .list_releases_for_target(&rustarrr_store::MediaTarget::Title {
            id: "anime-outcome".to_owned(),
        })
        .await
        .expect("list batched anime pack evaluations");
    assert_eq!(persisted_pack_evals.len(), 1);

    let checkpoint_ts = fixed_now;
    let mut invalid_cp = rustarrr_store::DownloadCheckpoint {
        item: rustarrr_domain::DownloadItem {
            id: "dl-invalid-cp".to_owned(),
            protocol: rustarrr_domain::DownloadProtocol::RealDebrid,
            name: "[SubsPlease] Skyline Knights - S01E04 (1080p).mkv".to_owned(),
            state: rustarrr_domain::DownloadState::Queued,
            progress_bps: 0,
            total_bytes: 1_100_000_000,
            downloaded_bytes: 0,
            output_path: None,
            error: None,
        },
        imported: false,
        external_id: None,
        orchestrator_state: Some("queued".to_owned()),
        failure_cause: None,
        request: Some(json!({
            "request": {
                "release_guid": "rel-cp-bad",
                "title": "[SubsPlease] Skyline Knights - S01E04 (1080p).mkv",
                "magnet_uri": null,
                "torrent_url": null,
                "info_hash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "save_dir": null,
                "sequential": false
            },
            "torrent_bytes_b64": null,
            "seeding_policy": { "_tag": "move_and_remove_at_zero" },
            "payload_expectation": { "_tag": "single_media" },
            "magnet_conversion_polls": 0
        })),
        rerouted_from: None,
    };
    store
        .upsert_download_checkpoint_atomic(&invalid_cp, None, None)
        .await
        .expect("persist queued checkpoint");
    invalid_cp.item.state = rustarrr_domain::DownloadState::Failed;
    invalid_cp.item.error = Some("invalid torrent payload: malware trap".to_owned());
    invalid_cp.orchestrator_state = Some("failed".to_owned());
    invalid_cp.failure_cause = Some(json!({
        "_tag": "invalid_payload",
        "reason": "torrent contains executable/malware trap files: setup.exe"
    }));
    store
        .upsert_download_checkpoint_atomic(&invalid_cp, None, None)
        .await
        .expect("persist invalid payload checkpoint");

    let cp_cycle = run_shadow_cycle(
        &store,
        None,
        &ShadowCycleConfig {
            run_id: Some("shadow-cp-run".to_owned()),
            use_stored_history: false,
            feed_releases: vec![
                IndexerRelease {
                    guid: "rel-cp-bad".to_owned(),
                    indexer_id: "idx-1".to_owned(),
                    title: "[SubsPlease] Skyline Knights - S01E04 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()),
                    size_bytes: Some(1_100_000_000),
                    seeders: Some(20),
                    leechers: Some(1),
                    published_at: Some(checkpoint_ts),
                    categories: vec![5070],
                },
                IndexerRelease {
                    guid: "rel-cp-good".to_owned(),
                    indexer_id: "idx-2".to_owned(),
                    title: "[SubsPlease] Skyline Knights - S01E04 (1080p).mkv".to_owned(),
                    download_url: None,
                    magnet_uri: None,
                    info_hash: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned()),
                    size_bytes: Some(1_200_000_000),
                    seeders: Some(25),
                    leechers: Some(1),
                    published_at: Some(checkpoint_ts),
                    categories: vec![5070],
                },
            ],
            legacy_decisions: vec![LegacyDecision {
                app: "sonarr".to_owned(),
                release_title: "[SubsPlease] Skyline Knights - S01E04 (1080p).mkv".to_owned(),
                action: LegacyAction::Grabbed,
                title_id: Some("anime-outcome".to_owned()),
                episode_id: Some("anime-outcome-s01e04".to_owned()),
                custom_format_score: None,
                occurred_at: Some(checkpoint_ts),
                event_id: Some("ev-cp-1".to_owned()),
                size_bytes: Some(1_100_000_000),
                indexer_id: Some("idx-1".to_owned()),
            }],
            now: Some(checkpoint_ts),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("run checkpoint shadow cycle");

    assert_eq!(cp_cycle.evaluations.len(), 2);
    let bad_eval = cp_cycle
        .evaluations
        .iter()
        .find(|e| !e.rustarrr_accepted)
        .expect("matching guid/hash candidate must be rejected");
    assert_eq!(
        bad_eval.improvement_reason,
        Some(rustarrr::ImprovementReason::PayloadRejected)
    );
    let good_eval = cp_cycle
        .evaluations
        .iter()
        .find(|e| e.rustarrr_accepted)
        .expect("different guid/hash sharing the same title must not be falsely rejected");
    assert!(good_eval.rejections.is_empty());

    ctx.shutdown().await;
}

#[tokio::test]
async fn shadow_maps_ordinal_season_dash_and_skips_unmonitored_feed_episodes() {
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx");
    ctx.seed_native_defaults().await.expect("seed native");

    let title_id = "sonarr:series:46".to_owned();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();

    store
        .upsert_title(&Title {
            id: title_id.clone(),
            kind: MediaKind::Anime,
            name: "Crimson Knight".to_owned(),
            sort_name: "crimson knight".to_owned(),
            year: Some(2020),
            aliases: vec!["Crimson Knight 2nd Season".to_owned()],
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("native-anime".to_owned()),
            root_path: None,
            aired_episode_count: Some(14),
            added_at: now,
        })
        .await
        .expect("upsert title");

    for (s, abs, monitored, date) in [
        (1u32, 2u32, false, NaiveDate::from_ymd_opt(2020, 1, 15)),
        (2u32, 14u32, true, NaiveDate::from_ymd_opt(2026, 12, 26)),
    ] {
        let sid = format!("sonarr:season:46:{s}");
        store
            .upsert_season(&Season {
                id: sid.clone(),
                title_id: title_id.clone(),
                season_number: s,
                monitored,
            })
            .await
            .expect("upsert season");
        store
            .upsert_episode(
                &sid,
                &Episode {
                    id: format!("sonarr:ep:46:s{s:02}e02"),
                    title_id: title_id.clone(),
                    season_number: s,
                    episode_number: 2,
                    absolute_number: Some(abs),
                    name: Some(format!("S{s:02}E02")),
                    air_date: date,
                    monitored,
                    canon_status: CanonStatus::Canon,
                },
            )
            .await
            .expect("upsert episode");
    }

    let feed = |guid: &str, title: &str, hash: &str, size_bytes: u64| IndexerRelease {
        guid: guid.to_owned(),
        indexer_id: "idx-nyaa".to_owned(),
        title: title.to_owned(),
        download_url: None,
        magnet_uri: None,
        info_hash: Some(hash.to_owned()),
        size_bytes: Some(size_bytes),
        seeders: Some(20),
        leechers: Some(1),
        published_at: Some(now),
        categories: vec![5070],
    };

    let cycle = run_shadow_cycle(
        &store,
        None,
        &ShadowCycleConfig {
            run_id: Some("shadow-ordinal-season".to_owned()),
            app: ShadowAppScope::Sonarr,
            use_stored_history: false,
            feed_releases: vec![
                feed(
                    "feed-s02e02",
                    "[Erai-raws] Crimson Knight 2nd Season - 02 [1080p CR WEBRip HEVC AAC][MultiSub][04E0A5C9]",
                    "a1b2c3d4",
                    750_000_000,
                ),
                feed(
                    "feed-unmonitored-s01e02",
                    "[SubsPlease] Crimson Knight S01E02 1080p WEB-DL AAC2.0 H.264",
                    "e5f60708",
                    750_000_000,
                ),
                feed(
                    "feed-unmonitored-rejected-s01e02",
                    "[ToonsHub] Crimson Knight S01E02 1080p WEB-DL AAC2.0 H.264",
                    "09101112",
                    760_000_000,
                ),
            ],
            legacy_decisions: vec![LegacyDecision {
                app: "sonarr".to_owned(),
                release_title: "[ToonsHub] Crimson Knight S01E02 1080p WEB-DL AAC2.0 H.264"
                    .to_owned(),
                action: LegacyAction::Rejected,
                title_id: Some(title_id.clone()),
                episode_id: Some("sonarr:ep:46:s01e02".to_owned()),
                custom_format_score: None,
                occurred_at: Some(now),
                event_id: Some("ev-46-rej".to_owned()),
                size_bytes: Some(760_000_000),
                indexer_id: Some("idx-nyaa".to_owned()),
            }],
            now: Some(now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("shadow cycle");

    assert_eq!(
        cycle.evaluations.len(),
        1,
        "unmonitored feed episode S01E02 must be skipped: {:?}",
        cycle.evaluations
    );
    assert_eq!(
        cycle.evaluations[0].target_id.as_deref(),
        Some("sonarr:ep:46:s02e02"),
        "2nd Season - 02 must map to S02E02, not S01E02"
    );

    ctx.shutdown().await;
}

#[tokio::test]
async fn stale_aired_episode_count_advances_across_live_shadow_title_get_and_scheduler() {
    use chrono::Duration as ChronoDuration;
    use rustarrr::engines::{
        ReleaseEvalContext, build_scoring_engine_for_profile,
        evaluate_release_for_title_with_context, profile_record_to_effective_profile,
    };
    use rustarrr::scheduler::run_aired_episode_check_once;
    use rustarrr::schema::TitleGetInput;

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx");
    ctx.seed_native_defaults().await.expect("seed native");

    let title_id = "sonarr:series:44".to_owned();
    let season_id = "sonarr:season:44:1".to_owned();
    let now = Utc::now();
    let today = now.date_naive();
    let aired_ep1 = today - ChronoDuration::days(10);
    let aired_ep2 = today - ChronoDuration::days(3);
    let future_ep3 = today + ChronoDuration::days(7);

    let title = Title {
        id: title_id.clone(),
        kind: MediaKind::Anime,
        name: "Amber Blade".to_owned(),
        sort_name: "amber blade".to_owned(),
        year: Some(2026),
        aliases: Vec::new(),
        external_ids: ExternalIds::default(),
        monitored: true,
        profile_id: Some("native-anime".to_owned()),
        root_path: Some("/media/anime".to_owned()),
        aired_episode_count: Some(1),
        added_at: now - ChronoDuration::days(5),
    };
    store.upsert_title(&title).await.expect("upsert title");
    store
        .upsert_season(&Season {
            id: season_id.clone(),
            title_id: title_id.clone(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("upsert season");

    let mut episodes = Vec::new();
    for (ep_num, air_date) in [(1u32, aired_ep1), (2, aired_ep2), (3, future_ep3)] {
        let ep = Episode {
            id: format!("sonarr:ep:44:{ep_num}"),
            title_id: title_id.clone(),
            season_number: 1,
            episode_number: ep_num,
            absolute_number: Some(ep_num),
            name: Some(format!("Ep {ep_num}")),
            air_date: Some(air_date),
            monitored: true,
            canon_status: CanonStatus::Canon,
        };
        store
            .upsert_episode(&season_id, &ep)
            .await
            .expect("upsert ep");
        episodes.push(ep);
    }

    let out_of_order_title_id = "sonarr:series:44b".to_owned();
    let out_of_order_season_id = "sonarr:season:44b:1".to_owned();
    store
        .upsert_title(&Title {
            id: out_of_order_title_id.clone(),
            kind: MediaKind::Series,
            name: "Out Of Order Show".to_owned(),
            sort_name: "out of order show".to_owned(),
            year: Some(2026),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: Some("native-anime".to_owned()),
            root_path: None,
            aired_episode_count: None,
            added_at: now - ChronoDuration::days(5),
        })
        .await
        .expect("upsert out of order title");
    store
        .upsert_season(&Season {
            id: out_of_order_season_id.clone(),
            title_id: out_of_order_title_id.clone(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("upsert out of order season");
    for (ep_num, air_date) in [(1u32, future_ep3), (2, aired_ep2)] {
        store
            .upsert_episode(
                &out_of_order_season_id,
                &Episode {
                    id: format!("sonarr:ep:44b:{ep_num}"),
                    title_id: out_of_order_title_id.clone(),
                    season_number: 1,
                    episode_number: ep_num,
                    absolute_number: None,
                    name: Some(format!("Ep {ep_num}")),
                    air_date: Some(air_date),
                    monitored: true,
                    canon_status: CanonStatus::Canon,
                },
            )
            .await
            .expect("upsert out of order ep");
    }

    let got = ctx
        .title_get(TitleGetInput {
            title_id: title_id.clone(),
        })
        .await
        .expect("title_get");
    assert_eq!(got.aired_episode_count, Some(2));

    let profiles = store.list_profiles().await.expect("profiles");
    let rule_packs = store.list_rule_packs().await.expect("rule_packs");
    let profile_rec = profiles
        .iter()
        .find(|p| p.id == "native-anime")
        .expect("native-anime profile");
    let profile = profile_record_to_effective_profile(profile_rec, title.kind);
    let engine =
        build_scoring_engine_for_profile(&profile, title.kind, &rule_packs).expect("engine");
    let (_, ep2_live) = evaluate_release_for_title_with_context(
        &engine,
        &profile,
        &title,
        &episodes,
        &ReleaseEvalContext {
            release_title: "[SubsPlease] Amber Blade S01E02 1080p WEB-DL AAC2.0 H.264",
            size_bytes: Some(700_000_000),
            original_language: None,
            existing: None,
            wanted_seasons: &[1],
        },
    )
    .expect("eval ep2");
    assert!(
        ep2_live.accepted,
        "confirmed-aired ep2 must not be blocked by stale aired_episode_count: {:?}",
        ep2_live.rejections
    );

    let grab = |event_id: &str, tid: &str, eid: &str, release_title: &str| LegacyDecision {
        app: "sonarr".to_owned(),
        release_title: release_title.to_owned(),
        action: LegacyAction::Grabbed,
        title_id: Some(tid.to_owned()),
        episode_id: Some(eid.to_owned()),
        custom_format_score: None,
        occurred_at: Some(now - ChronoDuration::days(1)),
        event_id: Some(event_id.to_owned()),
        size_bytes: Some(700_000_000),
        indexer_id: Some("idx-1".to_owned()),
    };

    let shadow = run_shadow_cycle(
        &store,
        None,
        &ShadowCycleConfig {
            run_id: Some("shadow-stale-count".to_owned()),
            app: ShadowAppScope::Sonarr,
            use_stored_history: false,
            legacy_decisions: vec![
                grab(
                    "ev-44-2",
                    &title_id,
                    "sonarr:ep:44:2",
                    "[SubsPlease] Amber Blade S01E02 1080p WEB-DL AAC2.0 H.264",
                ),
                grab(
                    "ev-44-mixed",
                    &title_id,
                    "sonarr:ep:44:2",
                    "[SubsPlease] Amber Blade S01E02-E03 1080p WEB-DL AAC2.0 H.264",
                ),
                grab(
                    "ev-44b-2",
                    &out_of_order_title_id,
                    "sonarr:ep:44b:2",
                    "Out Of Order Show S01E02 1080p WEB-DL AAC2.0 H.264",
                ),
            ],
            now: Some(now),
            ..ShadowCycleConfig::default()
        },
    )
    .await
    .expect("shadow cycle");

    let ep2_eval = shadow
        .evaluations
        .iter()
        .find(|e| e.release_title.contains("Amber Blade S01E02 "))
        .expect("ep2 eval");
    assert!(ep2_eval.rustarrr_accepted);
    assert_eq!(ep2_eval.divergence_kind, DivergenceKind::Match);

    let mixed_eval = shadow
        .evaluations
        .iter()
        .find(|e| e.release_title.contains("S01E02-E03"))
        .expect("mixed E02-E03 eval");
    assert!(!mixed_eval.rustarrr_accepted);
    assert_eq!(
        mixed_eval.divergence_kind,
        DivergenceKind::AiredGuardRejected
    );

    let reg_eval = shadow
        .evaluations
        .iter()
        .find(|e| e.target_id.as_deref() == Some("sonarr:ep:44b:2"))
        .expect("out-of-order ep2 eval");
    assert!(!reg_eval.rustarrr_accepted);
    assert_eq!(
        reg_eval.divergence_kind,
        DivergenceKind::LegacyGrabbedRustarrrRejected
    );
    assert_eq!(shadow.total_intentional_improvements, 1);
    assert_eq!(shadow.total_regressions, 1);

    run_aired_episode_check_once(&ctx, today)
        .await
        .expect("aired check");
    let persisted = store
        .get_title(&title_id)
        .await
        .expect("get title")
        .expect("title exists");
    assert_eq!(persisted.aired_episode_count, Some(2));

    let mut edited = persisted.clone();
    edited.monitored = false;
    edited.root_path = Some("/media/anime-v2".to_owned());
    store.upsert_title(&edited).await.expect("concurrent edit");
    store
        .advance_title_aired_episode_count(&title_id, 1)
        .await
        .expect("lower count ignored");
    assert_eq!(
        store
            .get_title(&title_id)
            .await
            .expect("get title")
            .expect("title exists")
            .aired_episode_count,
        Some(2)
    );
    store
        .advance_title_aired_episode_count(&title_id, 3)
        .await
        .expect("higher count persisted");
    let after_advance = store
        .get_title(&title_id)
        .await
        .expect("get title after advance")
        .expect("title exists");
    assert_eq!(after_advance.aired_episode_count, Some(3));
    assert!(!after_advance.monitored);
    assert_eq!(after_advance.root_path.as_deref(), Some("/media/anime-v2"));
    store
        .advance_title_aired_episode_count("sonarr:series:nonexistent", 5)
        .await
        .expect("nonexistent title");
    assert!(
        store
            .get_title("sonarr:series:nonexistent")
            .await
            .expect("get nonexistent")
            .is_none()
    );

    ctx.shutdown().await;
}
