mod support;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acid_cat_core::capnp::{CapnpMode, DialOptions, ServeOptions, dial, serve as serve_capnp};
use acid_cat_core::cli::{CliIo, run_cli};
use acid_cat_core::http::HttpClient;
use acid_cat_core::remote::{self, Handler};
use acid_cat_core::{Kind, Outcome, Session, SubscribeOptions};
use axum::Json;
use axum::Router;
use axum::routing::get;
use chrono::Utc;
use futures::StreamExt;
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::rt::TokioExecutor;
use rustarrr_app::schema::{
    DownloadCompletedPayload, DownloadFailedPayload, DownloadProgressedPayload, DownloadProtocol,
    DownloadState, EpisodeAiredPayload, HealthChangedPayload, HealthIssue, HealthSeverity,
    LibraryImportedPayload, LibraryReadyPayload, PolicyDecisionSummary, ReleaseGrabbedPayload,
    RuleScore,
};
use rustarrr_app::surfaces::{
    TARGET_API, TARGET_CLI, TARGET_MCP, capnp_server, cli_options, http_surface, mcp_surface,
};
use rustarrr_app::{
    AppContext, AppEndpointConfig, AuthContext, DomainEvent, ImportConfig, SCOPE_ADMIN,
    SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, StoreEventBus, build_app,
};
use rustarrr_domain::{
    ExternalIds as DomainExternalIds, IndexerRelease, MediaKind as DomainMediaKind, MetadataMatch,
};
use rustarrr_import::ImportRoots;
use rustarrr_meta::{MetadataRouter, MetadataRouterConfig, SurrealMetadataCache};
use rustarrr_store::{ShadowDivergenceRecord, ShadowRunRecord, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::Command as AsyncCommand;
use tokio_util::sync::CancellationToken;

use support::{
    MockDownloadBackend, MockIndexer, MockMetadataSource, MockSubtitleProvider,
    attach_mock_downloads, seed_fixture_store,
};

const HANG_GUARD: Duration = Duration::from_secs(15);
const SUBPROCESS_GUARD: Duration = Duration::from_secs(30);
const ADMIN_TOKEN: &str = "test-admin-token";
const READER_TOKEN: &str = "test-reader-token";

struct CapabilityCase {
    id: &'static str,
    input: Value,
    assert_key: &'static str,
}

struct EventCase {
    id: &'static str,
    input: Value,
    event: DomainEvent,
    expected_key: &'static str,
    expected_value: Value,
}

struct LiveFixtureGuard {
    handle: tokio::task::JoinHandle<()>,
    _downloads: MockDownloadBackend,
    _tmp: TempDir,
    import_src: String,
}

impl Drop for LiveFixtureGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn context_with_live_fixtures() -> (Arc<AppContext>, Arc<StoreEventBus>, LiveFixtureGuard) {
    let tmp = TempDir::new().expect("surface tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    let cache_dir = tmp.path().join("sub-cache");
    std::fs::create_dir_all(&lib_root).expect("lib root");
    std::fs::create_dir_all(&dl_root).expect("dl root");
    let router = Router::new()
        .route(
            "/api/v3/movie",
            get(|| async {
                Json(json!([{
                    "id": 1,
                    "title": "Surface Film",
                    "sortTitle": "surface film",
                    "year": 2025,
                    "monitored": true,
                    "qualityProfileId": 1,
                    "added": "2026-11-01T00:00:00Z",
                    "alternateTitles": [],
                    "movieFile": null
                }]))
            }),
        )
        .route(
            "/api/v3/qualityprofile",
            get(|| async {
                Json(json!([{
                    "id": 1,
                    "name": "Surface 1080p",
                    "upgradeAllowed": true,
                    "cutoff": 3,
                    "minFormatScore": 0,
                    "cutoffFormatScore": 100,
                    "items": [{ "quality": { "id": 3, "name": "WEBDL-1080p" }, "items": [], "allowed": true }],
                    "formatItems": [{ "format": 1, "name": "Surface CF", "score": 50 }]
                }]))
            }),
        )
        .route(
            "/api/v3/customformat",
            get(|| async {
                Json(json!([{
                    "id": 1,
                    "name": "Surface CF",
                    "specifications": [{
                        "name": "WEB-DL",
                        "implementation": "SourceSpecification",
                        "negate": false,
                        "required": true,
                        "fields": [{ "name": "value", "value": 7 }]
                    }]
                }]))
            }),
        )
        .route(
            "/api/v3/indexer",
            get(|| async {
                Json(json!([{
                    "id": 1,
                    "name": "Surface Indexer",
                    "implementation": "Torznab",
                    "protocol": "torrent",
                    "priority": 25,
                    "enableRss": true,
                    "enableAutomaticSearch": true,
                    "enableInteractiveSearch": true,
                    "supportsRss": true,
                    "supportsSearch": true,
                    "fields": []
                }]))
            }),
        )
        .route(
            "/api/v3/history",
            get(|| async {
                Json(json!({
                    "page": 1,
                    "pageSize": 50,
                    "totalRecords": 1,
                    "records": [{
                        "id": 1,
                        "movieId": 1,
                        "sourceTitle": "Surface.Film.2025.1080p.WEB-DL-GRP",
                        "eventType": "grabbed",
                        "date": "2026-11-02T00:00:00Z",
                        "languages": [{ "id": 1, "name": "English" }],
                        "customFormatScore": 50,
                        "customFormats": [{ "id": 1, "name": "Surface CF" }],
                        "qualityCutoffNotMet": false
                    }]
                }))
            }),
        )
        .route(
            "/api/v3/blocklist",
            get(|| async {
                Json(json!({
                    "page": 1,
                    "pageSize": 50,
                    "totalRecords": 0,
                    "records": []
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind surface mock radarr");
    let addr = listener.local_addr().expect("surface mock addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    let store = Arc::new(Store::connect_memory().await.expect("connect memory store"));
    let (_, import_src) = seed_fixture_store(&store, &lib_root, &dl_root).await;
    let now = Utc::now();
    let run = ShadowRunRecord {
        id: "surface-shadow-run-1".to_owned(),
        app: "radarr".to_owned(),
        started_at: now,
        completed_at: now,
        candidates_evaluated: 2,
        matches: 1,
        divergences: 1,
        feed_indexers_ok: 1,
        feed_indexers_failed: 0,
        feed_errors: Vec::new(),
        feed_candidates_evaluated: 2,
        history_replay_candidates_evaluated: 0,
        summary: json!({
            "by_app": {
                "radarr": {
                    "evaluated": 2,
                    "matches": 1,
                    "divergences": 1,
                    "feed_evaluated": 2,
                    "history_replay_evaluated": 0
                }
            }
        }),
    };
    let div = ShadowDivergenceRecord {
        id: "surface-shadow-div-1".to_owned(),
        run_id: run.id.clone(),
        app: "radarr".to_owned(),
        target_kind: "title".to_owned(),
        target_id: Some("radarr:movie:1".to_owned()),
        release_id: None,
        release_title: "Surface.Film.2025.1080p.WEB-DL-GRP".to_owned(),
        rustarrr_decision: "accepted".to_owned(),
        legacy_action: "not_grabbed".to_owned(),
        divergence_kind: "rustarrr_accepted_legacy_not_grabbed".to_owned(),
        improvement_reason: None,
        score: 50,
        matched_rules: vec![rustarrr_domain::RuleScore {
            rule_name: "Surface CF".to_owned(),
            score: 50,
        }],
        rejections: Vec::new(),
        recorded_at: now,
    };
    store
        .record_shadow_run_atomic(&run, &[div])
        .await
        .expect("seed surface shadow run");

    let meta_source = Arc::new(MockMetadataSource {
        matches: vec![MetadataMatch {
            name: "Dune".to_owned(),
            kind: DomainMediaKind::Movie,
            year: Some(2021),
            external_ids: DomainExternalIds {
                tmdb: Some(438631),
                ..DomainExternalIds::default()
            },
            overview: None,
        }],
    });
    let meta_router = Arc::new(MetadataRouter::new(
        MetadataRouterConfig::empty().with_sources_for(DomainMediaKind::Movie, vec![meta_source]),
        Arc::new(SurrealMetadataCache::new((*store).clone())),
    ));

    let base_ctx = AppContext::from_store(Arc::clone(&store), true)
        .await
        .expect("surface app context")
        .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root.clone()]))
        .with_subtitle_providers(vec![Arc::new(MockSubtitleProvider)])
        .with_subtitle_cache_dir(cache_dir)
        .with_metadata_router(meta_router)
        .with_import_sources(ImportConfig {
            radarr: Some(AppEndpointConfig::new(
                format!("http://{addr}"),
                "surface-key",
            )),
            dry_run: true,
            ..ImportConfig::default()
        });
    let (wired_ctx, downloads_guard) = attach_mock_downloads(base_ctx, dl_root, true).await;
    let ctx = Arc::new(wired_ctx);
    ctx.register_indexer(Arc::new(MockIndexer {
        id: "idx-nyaa".to_owned(),
        releases: vec![IndexerRelease {
            guid: "rel-1".to_owned(),
            indexer_id: "idx-nyaa".to_owned(),
            title: "Example.Film.2024.1080p.WEB-DL.H265-GRP".to_owned(),
            download_url: None,
            magnet_uri: Some(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".to_owned(),
            ),
            info_hash: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
            size_bytes: Some(4_200_000_000),
            seeders: Some(42),
            leechers: Some(3),
            published_at: Some(now),
            categories: vec![2000],
        }],
        fail: Arc::new(AtomicBool::new(false)),
    }))
    .await;
    let bus = Arc::clone(ctx.store_bus());
    ctx.register_token(
        ADMIN_TOKEN,
        AuthContext::with_scopes(
            Some("admin-client".to_owned()),
            [SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN],
        ),
    );
    ctx.register_token(
        READER_TOKEN,
        AuthContext::with_scopes(Some("reader-client".to_owned()), [SCOPE_MEDIA_READ]),
    );
    (
        ctx,
        bus,
        LiveFixtureGuard {
            handle,
            _downloads: downloads_guard,
            _tmp: tmp,
            import_src,
        },
    )
}

fn assert_capability_output(surface: &str, id: &str, assert_key: &str, value: &Value) {
    assert!(
        value.get(assert_key).is_some(),
        "{surface} {id} output missing '{assert_key}': {value}"
    );
    if id == "migrate.import" {
        assert_eq!(
            value["zeroLoss"],
            json!(true),
            "{surface} migrate.import zeroLoss must be true: {value}"
        );
        assert_eq!(
            value["movies"]["persisted"],
            json!(1),
            "{surface} migrate.import must import real mock movie: {value}"
        );
        assert_eq!(
            value["customFormats"]["persisted"],
            json!(1),
            "{surface} migrate.import must compile real mock CF: {value}"
        );
        assert_eq!(
            value["historyEntries"]["persisted"],
            json!(1),
            "{surface} migrate.import must import real mock history: {value}"
        );
    }
    if id == "shadow.diff" {
        assert_eq!(
            value["totalRuns"],
            json!(1),
            "{surface} shadow.diff must read seeded SurrealDB shadow run: {value}"
        );
        assert_eq!(
            value["totalDivergences"],
            json!(1),
            "{surface} shadow.diff must report seeded divergence: {value}"
        );
        assert_eq!(
            value["divergences"].as_array().map(Vec::len),
            Some(1),
            "{surface} shadow.diff must return persisted divergence record: {value}"
        );
    }
}

async fn context_with_test_tokens() -> (Arc<AppContext>, Arc<StoreEventBus>, TempDir, String) {
    let tmp = TempDir::new().expect("token tempdir");
    let lib_root = tmp.path().join("library");
    let dl_root = tmp.path().join("downloads");
    std::fs::create_dir_all(&lib_root).expect("lib root");
    std::fs::create_dir_all(&dl_root).expect("dl root");
    let store = Arc::new(Store::connect_memory().await.expect("mem store"));
    let (_, import_src) = seed_fixture_store(&store, &lib_root, &dl_root).await;
    let ctx = Arc::new(
        AppContext::from_store(store, false)
            .await
            .expect("test token ctx")
            .with_import_roots(ImportRoots::new(vec![lib_root], vec![dl_root])),
    );
    let bus = Arc::clone(ctx.store_bus());
    ctx.register_token(
        ADMIN_TOKEN,
        AuthContext::with_scopes(
            Some("admin-client".to_owned()),
            [SCOPE_MEDIA_READ, SCOPE_MEDIA_WRITE, SCOPE_ADMIN],
        ),
    );
    ctx.register_token(
        READER_TOKEN,
        AuthContext::with_scopes(Some("reader-client".to_owned()), [SCOPE_MEDIA_READ]),
    );
    (ctx, bus, tmp, import_src)
}

fn capability_cases(import_src: &str) -> Vec<CapabilityCase> {
    vec![
        CapabilityCase {
            id: "title.find",
            input: json!({ "query": "Example" }),
            assert_key: "items",
        },
        CapabilityCase {
            id: "title.get",
            input: json!({ "titleId": "title-1" }),
            assert_key: "titleId",
        },
        CapabilityCase {
            id: "library.add",
            input: json!({ "titleId": "title-added", "kind": "series", "name": "Added Show", "year": 2025, "seasons": [1] }),
            assert_key: "titleId",
        },
        CapabilityCase {
            id: "library.list",
            input: json!({ "limit": 10 }),
            assert_key: "items",
        },
        CapabilityCase {
            id: "library.status",
            input: json!({ "titleId": "title-1" }),
            assert_key: "items",
        },
        CapabilityCase {
            id: "library.import",
            input: json!({ "titleId": "title-added", "sourcePath": import_src, "season": 1, "episode": 1 }),
            assert_key: "mediaFileId",
        },
        CapabilityCase {
            id: "library.remove",
            input: json!({ "titleId": "title-added", "deleteFiles": true, "cancelDownloads": true }),
            assert_key: "removedFromDb",
        },
        CapabilityCase {
            id: "download.list",
            input: json!({}),
            assert_key: "items",
        },
        CapabilityCase {
            id: "download.releases",
            input: json!({ "titleId": "title-1" }),
            assert_key: "releases",
        },
        CapabilityCase {
            id: "download.grab",
            input: json!({ "titleId": "title-1", "releaseGuid": "rel-1", "protocol": "real_debrid" }),
            assert_key: "downloadId",
        },
        CapabilityCase {
            id: "download.magnet",
            input: json!({ "magnetUri": "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567", "titleId": "title-1" }),
            assert_key: "downloadId",
        },
        CapabilityCase {
            id: "download.cancel",
            input: json!({ "downloadId": "dl-1", "deleteData": false }),
            assert_key: "cancelled",
        },
        CapabilityCase {
            id: "stream.find",
            input: json!({ "titleId": "title-1" }),
            assert_key: "streams",
        },
        CapabilityCase {
            id: "indexer.add",
            input: json!({ "name": "Knaben", "definition": "knaben", "priority": 20 }),
            assert_key: "indexer",
        },
        CapabilityCase {
            id: "indexer.list",
            input: json!({ "enabledOnly": true }),
            assert_key: "items",
        },
        CapabilityCase {
            id: "indexer.test",
            input: json!({ "indexerId": "idx-nyaa" }),
            assert_key: "reachable",
        },
        CapabilityCase {
            id: "indexer.search",
            input: json!({ "query": "Example" }),
            assert_key: "items",
        },
        CapabilityCase {
            id: "subtitle.find",
            input: json!({ "mediaFileId": "file-1", "languages": ["en", "th"] }),
            assert_key: "candidates",
        },
        CapabilityCase {
            id: "subtitle.get",
            input: json!({ "mediaFileId": "file-1", "language": "th", "allowTranslate": true }),
            assert_key: "subtitle",
        },
        CapabilityCase {
            id: "subtitle.sync",
            input: json!({ "subtitleId": "sub-1", "mode": "cue" }),
            assert_key: "synced",
        },
        CapabilityCase {
            id: "subtitle.check",
            input: json!({ "subtitleId": "sub-1" }),
            assert_key: "passed",
        },
        CapabilityCase {
            id: "profile.list",
            input: json!({}),
            assert_key: "items",
        },
        CapabilityCase {
            id: "profile.set",
            input: json!({
                "profileId": "anime-1080p",
                "name": "Anime 1080p",
                "cutoff": "bluray_1080p",
                "upgradeAllowed": true,
                "minCustomFormatScore": 0,
                "wantedSubtitleLanguages": ["en", "th"]
            }),
            assert_key: "profile",
        },
        CapabilityCase {
            id: "policy.list",
            input: json!({}),
            assert_key: "items",
        },
        CapabilityCase {
            id: "policy.set",
            input: json!({
                "policyId": "anime-guard",
                "name": "Anime Guard",
                "kind": "scoring",
                "regoSource": "package rustarrr.anime\nimport rego.v1\ndefault score := 10",
                "enabled": true
            }),
            assert_key: "policy",
        },
        CapabilityCase {
            id: "health.get",
            input: json!({}),
            assert_key: "healthy",
        },
        CapabilityCase {
            id: "migrate.import",
            input: json!({ "dryRun": true }),
            assert_key: "zeroLoss",
        },
        CapabilityCase {
            id: "shadow.diff",
            input: json!({}),
            assert_key: "totalRuns",
        },
    ]
}

fn event_cases() -> Vec<EventCase> {
    vec![
        EventCase {
            id: "release.grabbed",
            input: json!({ "titleId": "title-1" }),
            event: DomainEvent::ReleaseGrabbed(ReleaseGrabbedPayload {
                download_id: "dl-evt-1".to_owned(),
                title_id: "title-1".to_owned(),
                release_guid: "rel-1".to_owned(),
                release_title: "Example.Film.2024.1080p.WEB-DL-GRP".to_owned(),
                indexer_id: "idx-nyaa".to_owned(),
                protocol: DownloadProtocol::RealDebrid,
                decision: PolicyDecisionSummary {
                    accepted: true,
                    total_score: 120,
                    matched_rules: vec![RuleScore {
                        rule_name: "web_dl_1080p".to_owned(),
                        score: 120,
                    }],
                    rejections: Vec::new(),
                },
                reason: "Best match".to_owned(),
            }),
            expected_key: "releaseGuid",
            expected_value: json!("rel-1"),
        },
        EventCase {
            id: "download.progressed",
            input: json!({ "downloadId": "dl-evt-2" }),
            event: DomainEvent::DownloadProgressed(DownloadProgressedPayload {
                download_id: "dl-evt-2".to_owned(),
                title_id: Some("title-1".to_owned()),
                protocol: DownloadProtocol::BitTorrent,
                state: DownloadState::Downloading,
                progress_bps: 7500,
                downloaded_bytes: 750,
                total_bytes: 1000,
            }),
            expected_key: "progressBps",
            expected_value: json!(7500),
        },
        EventCase {
            id: "download.completed",
            input: json!({ "downloadId": "dl-evt-3" }),
            event: DomainEvent::DownloadCompleted(DownloadCompletedPayload {
                download_id: "dl-evt-3".to_owned(),
                title_id: Some("title-1".to_owned()),
                protocol: DownloadProtocol::RealDebrid,
                output_path: "/downloads/example.mkv".to_owned(),
                total_bytes: 1000,
            }),
            expected_key: "outputPath",
            expected_value: json!("/downloads/example.mkv"),
        },
        EventCase {
            id: "download.failed",
            input: json!({ "downloadId": "dl-evt-4" }),
            event: DomainEvent::DownloadFailed(DownloadFailedPayload {
                download_id: "dl-evt-4".to_owned(),
                title_id: Some("title-1".to_owned()),
                protocol: DownloadProtocol::RealDebrid,
                cause: "infringing".to_owned(),
                rerouted_to_bit_torrent: true,
            }),
            expected_key: "reroutedToBitTorrent",
            expected_value: json!(true),
        },
        EventCase {
            id: "library.imported",
            input: json!({ "titleId": "title-1" }),
            event: DomainEvent::LibraryImported(LibraryImportedPayload {
                media_file_id: "file-evt-5".to_owned(),
                title_id: "title-1".to_owned(),
                path: "/media/movies/Example Film (2024)/Example Film (2024).mkv".to_owned(),
                size_bytes: 4096,
                crc32: Some(1234),
                jellyfin_item_id: Some("jf-5".to_owned()),
            }),
            expected_key: "mediaFileId",
            expected_value: json!("file-evt-5"),
        },
        EventCase {
            id: "library.ready",
            input: json!({ "titleId": "title-1" }),
            event: DomainEvent::LibraryReady(LibraryReadyPayload {
                media_file_id: "file-evt-6".to_owned(),
                title_id: "title-1".to_owned(),
                path: "/media/movies/Example Film (2024)/Example Film (2024).mkv".to_owned(),
                verified_languages: vec!["en".to_owned(), "th".to_owned()],
            }),
            expected_key: "verifiedLanguages",
            expected_value: json!(["en", "th"]),
        },
        EventCase {
            id: "episode.aired",
            input: json!({ "titleId": "title-2" }),
            event: DomainEvent::EpisodeAired(EpisodeAiredPayload {
                title_id: "title-2".to_owned(),
                episode_id: "ep-1".to_owned(),
                season_number: 1,
                episode_number: 4,
                search_started: true,
            }),
            expected_key: "episodeId",
            expected_value: json!("ep-1"),
        },
        EventCase {
            id: "health.changed",
            input: json!({ "component": "indexer:idx-nyaa" }),
            event: DomainEvent::HealthChanged(HealthChangedPayload {
                healthy: false,
                issue: HealthIssue {
                    component: "indexer:idx-nyaa".to_owned(),
                    severity: HealthSeverity::Warning,
                    cause: "Backed off after HTTP 429".to_owned(),
                    retry_after: None,
                },
            }),
            expected_key: "healthy",
            expected_value: json!(false),
        },
    ]
}

#[tokio::test]
async fn rust_session_runs_every_capability_failure_event_and_daemon_serve() {
    let app = build_app().expect("build app");
    let (context, _, guard) = context_with_live_fixtures().await;
    let session = Session::open(&app, TARGET_API, context.clone());
    let cancel = CancellationToken::new();

    for case in capability_cases(&guard.import_src) {
        let outcome = session.invoke(case.id, case.input, &cancel).await;
        match outcome {
            Outcome::Value(value) => {
                assert_capability_output("session", case.id, case.assert_key, &value);
            }
            other => panic!("session {} expected Outcome::Value, got {other:?}", case.id),
        }
    }

    let not_found = session
        .invoke("title.get", json!({ "titleId": "missing" }), &cancel)
        .await;
    assert!(
        matches!(not_found, Outcome::Failure(ref v) if v["_tag"] == "TitleNotFound"),
        "expected tagged TitleNotFound failure, got {not_found:?}"
    );

    let invalid_policy = session
        .invoke(
            "policy.set",
            json!({
                "policyId": "bad",
                "name": "Bad",
                "kind": "scoring",
                "regoSource": "not valid rego",
                "enabled": true
            }),
            &cancel,
        )
        .await;
    assert!(
        matches!(invalid_policy, Outcome::Failure(ref v) if v["_tag"] == "InvalidPolicy"),
        "expected tagged InvalidPolicy failure, got {invalid_policy:?}"
    );

    let invalid_input = session
        .invoke("title.find", json!({ "query": "" }), &cancel)
        .await;
    assert!(
        matches!(invalid_input, Outcome::CallFailure(ref cf) if cf.kind == Kind::InvalidInput),
        "expected InvalidInput on empty query, got {invalid_input:?}"
    );

    let mut last_cursor = None;
    for case in event_cases() {
        let mut sub = session
            .subscribe(case.id, case.input, SubscribeOptions::default())
            .expect("subscribe");
        context.publish_event(case.event).await.expect("publish");
        let occ = tokio::time::timeout(HANG_GUARD, sub.next())
            .await
            .expect("event timeout")
            .expect("event stream item")
            .expect("event occurrence");
        assert_eq!(occ.name, case.id);
        assert_eq!(occ.data[case.expected_key], case.expected_value);
        last_cursor = occ.cursor;
        sub.cancel();
    }

    let replay_cursor = last_cursor.expect("event must emit cursor");
    context
        .publish_event(DomainEvent::EpisodeAired(EpisodeAiredPayload {
            title_id: "title-replay".to_owned(),
            episode_id: "ep-replay".to_owned(),
            season_number: 2,
            episode_number: 1,
            search_started: true,
        }))
        .await
        .expect("publish replay");
    let mut resumed = session
        .subscribe(
            "episode.aired",
            json!({ "titleId": "title-replay" }),
            SubscribeOptions {
                cursor: Some(replay_cursor),
                ..SubscribeOptions::default()
            },
        )
        .expect("resumed subscribe");
    let replayed = tokio::time::timeout(HANG_GUARD, resumed.next())
        .await
        .expect("replay timeout")
        .expect("replay item")
        .expect("replay occurrence");
    assert_eq!(replayed.data["episodeId"], json!("ep-replay"));
    resumed.cancel();
    session.close();

    let cli_session = Session::open(&app, TARGET_CLI, context.clone());
    let serve_cancel = CancellationToken::new();
    let trigger = serve_cancel.clone();
    let serve_task = tokio::spawn({
        let cli_session = cli_session.clone();
        async move {
            cli_session
                .invoke(
                    "daemon.serve",
                    json!({ "host": "127.0.0.1", "port": 0, "capnpPort": 0 }),
                    &serve_cancel,
                )
                .await
        }
    });
    let live_base = tokio::time::timeout(HANG_GUARD, context.wait_serving_url())
        .await
        .expect("daemon.serve listen timeout");
    let probe_client = HttpClient::new(&format!("{live_base}/api")).expect("daemon http client");
    assert!(matches!(
        probe_client.invoke("health.get", &json!({})).await,
        Outcome::Value(ref v) if v["healthy"] == json!(true)
    ));
    assert!(matches!(
        probe_client.invoke("library.list", &json!({})).await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Unauthenticated
    ));
    trigger.cancel();
    let serve_outcome = tokio::time::timeout(HANG_GUARD, serve_task)
        .await
        .expect("daemon.serve shutdown timeout")
        .expect("daemon.serve join");
    match serve_outcome {
        Outcome::Value(value) => {
            assert_eq!(value["httpUrl"], json!(format!("{live_base}/api")));
            assert_eq!(value["mcpUrl"], json!(format!("{live_base}/mcp")));
            assert!(value["capnpAddress"].as_str().is_some());
        }
        other => panic!("expected daemon.serve Outcome::Value, got {other:?}"),
    }
    assert_eq!(context.current_serving_url(), None);
    cli_session.close();
}

#[tokio::test]
async fn cli_surface_runs_every_capability_alias_and_event_watch() {
    let bin = env!("CARGO_BIN_EXE_rustarrr");

    let list_out = Command::new(bin).arg("list").output().expect("run list");
    assert!(list_out.status.success(), "list failed: {:?}", list_out);
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse list json");
    let listed_ids: BTreeSet<String> = list_json
        .as_array()
        .expect("list array")
        .iter()
        .map(|entry| entry["id"].as_str().expect("id").to_owned())
        .collect();
    for case in capability_cases("/unused.mkv") {
        assert!(listed_ids.contains(case.id), "CLI list missing {}", case.id);
    }
    assert!(listed_ids.contains("daemon.serve"));
    assert!(listed_ids.contains("daemon.mcp"));
    for case in event_cases() {
        assert!(listed_ids.contains(case.id), "CLI list missing {}", case.id);
    }

    let health_out = Command::new(bin)
        .arg("health")
        .output()
        .expect("run health alias");
    assert!(health_out.status.success());
    let health_json: Value = serde_json::from_slice(&health_out.stdout).expect("health json");
    assert_eq!(health_json["healthy"], json!(true));

    let cli_db_tmp = TempDir::new().expect("cli db tmp");
    let cli_db_path = cli_db_tmp.path().join("surrealkv");
    let cli_lib = cli_db_tmp.path().join("lib");
    let cli_dl = cli_db_tmp.path().join("dl");
    std::fs::create_dir_all(&cli_lib).expect("cli lib");
    std::fs::create_dir_all(&cli_dl).expect("cli dl");
    {
        let cli_store = Store::connect_surrealkv(&cli_db_path)
            .await
            .expect("open cli surrealkv");
        seed_fixture_store(&cli_store, &cli_lib, &cli_dl).await;
        cli_store.shutdown().await.expect("close cli surrealkv");
    }

    let find_out = Command::new(bin)
        .args(["find", "Example"])
        .env("RUSTARRR_DB_PATH", &cli_db_path)
        .output()
        .expect("run find alias");
    assert!(
        find_out.status.success(),
        "find failed: {}",
        String::from_utf8_lossy(&find_out.stderr)
    );
    let find_json: Value = serde_json::from_slice(&find_out.stdout).expect("find json");
    assert!(!find_json["items"].as_array().expect("items").is_empty());

    let app = build_app().expect("build app");
    let (context, _, guard) = context_with_live_fixtures().await;
    let options = cli_options();

    for case in capability_cases(&guard.import_src) {
        let stdout = Arc::new(Mutex::new(Vec::<String>::new()));
        let stderr = Arc::new(Mutex::new(Vec::<String>::new()));
        let stdout_cap = stdout.clone();
        let stderr_cap = stderr.clone();
        let mut io = CliIo {
            stdout: Box::new(move |line| stdout_cap.lock().unwrap().push(line.to_owned())),
            stderr: Box::new(move |line| stderr_cap.lock().unwrap().push(line.to_owned())),
            write: Box::new(|_| {}),
            stdin: Box::new(|| Ok(Vec::new())),
            cancel: CancellationToken::new(),
        };
        let args = vec![
            "call".to_owned(),
            case.id.to_owned(),
            case.input.to_string(),
        ];
        let code = run_cli(&app, context.clone(), &options, &args, &mut io)
            .await
            .expect("run_cli");
        assert_eq!(
            code,
            0,
            "CLI call {} failed with stderr: {:?}",
            case.id,
            stderr.lock().unwrap()
        );
        let lines = stdout.lock().unwrap();
        let parsed: Value = serde_json::from_str(&lines.join("\n"))
            .unwrap_or_else(|e| panic!("CLI call {} invalid JSON: {e}", case.id));
        assert_capability_output("CLI call", case.id, case.assert_key, &parsed);
    }

    for case in event_cases() {
        let envelope = context.publish_event(case.event).await.expect("publish");
        let prev_cursor = envelope.sequence.saturating_sub(1).to_string();
        let stdout = Arc::new(Mutex::new(Vec::<String>::new()));
        let stdout_cap = stdout.clone();
        let cancel = CancellationToken::new();
        let cancel_on_line = cancel.clone();

        let mut io = CliIo {
            stdout: Box::new(move |line| {
                stdout_cap.lock().unwrap().push(line.to_owned());
                cancel_on_line.cancel();
            }),
            stderr: Box::new(|_| {}),
            write: Box::new(|_| {}),
            stdin: Box::new(|| Ok(Vec::new())),
            cancel,
        };

        let mut args = vec![
            "watch".to_owned(),
            case.id.to_owned(),
            "--cursor".to_owned(),
            prev_cursor,
        ];
        if let Some(obj) = case.input.as_object() {
            for (key, value) in obj {
                args.push(format!("--{key}"));
                args.push(value.as_str().expect("filter string value").to_owned());
            }
        }
        let code = tokio::time::timeout(
            HANG_GUARD,
            run_cli(&app, context.clone(), &options, &args, &mut io),
        )
        .await
        .expect("CLI watch timeout")
        .expect("CLI watch result");
        assert!(
            code == 0 || code == 130,
            "CLI watch {} exited with unexpected code {code}",
            case.id
        );

        let lines = stdout.lock().unwrap();
        assert!(
            !lines.is_empty(),
            "CLI watch {} produced no stdout lines",
            case.id
        );
        let parsed: Value = serde_json::from_str(&lines[0]).expect("parse watched event line");
        assert_eq!(parsed["name"], json!(case.id));
        assert_eq!(parsed["data"][case.expected_key], case.expected_value);
    }
}

#[tokio::test]
async fn cli_subprocess_forwards_watch_and_calls_to_running_daemon() {
    let app = build_app().expect("build app");
    let (context, bus, _tmp, import_src) = context_with_test_tokens().await;
    let routes: Vec<(String, Arc<dyn Handler>)> =
        vec![("/api".to_owned(), Arc::new(http_surface(app, context)))];
    let server = remote::serve("127.0.0.1:0".parse().unwrap(), routes)
        .await
        .expect("serve daemon http");
    let api_url = format!("{}/api", server.url());
    let bin = env!("CARGO_BIN_EXE_rustarrr");

    let mut watch_child = AsyncCommand::new(bin)
        .args(["watch", "library.imported", "--titleId", "title-1"])
        .env("RUSTARRR_URL", &api_url)
        .env("RUSTARRR_TOKEN", ADMIN_TOKEN)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn rustarrr watch");

    tokio::time::timeout(HANG_GUARD, bus.wait_for_subscribers(1))
        .await
        .expect("rustarrr watch did not register subscription");

    let import_arg = json!({
        "titleId": "title-1",
        "sourcePath": import_src,
    })
    .to_string();
    let call_output = tokio::time::timeout(
        HANG_GUARD,
        AsyncCommand::new(bin)
            .args(["call", "library.import", &import_arg])
            .env("RUSTARRR_URL", &api_url)
            .env("RUSTARRR_TOKEN", ADMIN_TOKEN)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("forwarded call timeout")
    .expect("forwarded call output");
    assert!(
        call_output.status.success(),
        "forwarded library.import failed: {}",
        String::from_utf8_lossy(&call_output.stderr)
    );

    let stdout = watch_child.stdout.take().expect("watch stdout");
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(HANG_GUARD, lines.next_line())
        .await
        .expect("watch stdout line timeout")
        .expect("watch stdout io")
        .expect("watch stdout eof before event");
    let parsed: Value = serde_json::from_str(&line).expect("parse forwarded watch json");
    assert_eq!(parsed["name"], json!("library.imported"));
    assert_eq!(parsed["data"]["titleId"], json!("title-1"));
    assert!(parsed["data"]["mediaFileId"].as_str().is_some());

    let _ = watch_child.kill().await;
    let _ = watch_child.wait().await;
    server.close().await;
}

#[tokio::test]
async fn daemon_mcp_stdio_smoke_test() {
    let bin = env!("CARGO_BIN_EXE_rustarrr");
    let mut child = AsyncCommand::new(bin)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn rustarrr mcp");

    let mut stdin = child.stdin.take().expect("mcp stdin");
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "smoke", "version": "0.1.0" }
        }
    });
    stdin
        .write_all(format!("{init}\n").as_bytes())
        .await
        .expect("write initialize");
    stdin.shutdown().await.expect("close stdin");
    drop(stdin);

    let output = tokio::time::timeout(HANG_GUARD, child.wait_with_output())
        .await
        .expect("rustarrr mcp timeout")
        .expect("rustarrr mcp output");
    assert!(
        output.status.success(),
        "rustarrr mcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout_text = String::from_utf8_lossy(&output.stdout);
    let first_line = stdout_text
        .lines()
        .next()
        .expect("mcp stdio must respond to initialize");
    let resp: Value = serde_json::from_str(first_line).expect("parse mcp stdio response");
    assert_eq!(resp["id"], json!(1));
    assert_eq!(resp["result"]["serverInfo"]["name"], json!("rustarrr"));
}

#[tokio::test]
async fn http_surface_enforces_auth_and_runs_every_capability_and_event() {
    let app = build_app().expect("build app");
    let (context, _, guard) = context_with_live_fixtures().await;
    let routes: Vec<(String, Arc<dyn Handler>)> = vec![(
        "/api".to_owned(),
        Arc::new(http_surface(app, context.clone())),
    )];
    let server = remote::serve("127.0.0.1:0".parse().unwrap(), routes)
        .await
        .expect("serve http");
    let api_url = format!("{}/api", server.url());

    let anon = HttpClient::new(&api_url).expect("anon http client");
    assert!(matches!(
        anon.invoke("health.get", &json!({})).await,
        Outcome::Value(ref v) if v["healthy"] == json!(true)
    ));
    assert!(matches!(
        anon.invoke("library.add", &json!({ "titleId": "unauth", "kind": "movie", "name": "No" })).await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Unauthenticated
    ));
    assert!(matches!(
        anon.invoke("indexer.add", &json!({ "name": "No", "definition": "torznab" })).await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Unauthenticated
    ));

    let raw_http = HyperClient::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();
    let unauth_req = Request::builder()
        .method(Method::POST)
        .uri(format!("{api_url}/capabilities/library.list"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from("{}")))
        .expect("unauth request");
    let unauth_resp = raw_http.request(unauth_req).await.expect("unauth response");
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        unauth_resp
            .headers()
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok()),
        Some("Bearer")
    );

    let reader = HttpClient::new(&api_url)
        .expect("reader http client")
        .header("Authorization", &format!("Bearer {READER_TOKEN}"))
        .expect("reader header");
    assert!(matches!(
        reader.invoke("library.list", &json!({})).await,
        Outcome::Value(_)
    ));
    assert!(matches!(
        reader
            .invoke(
                "library.add",
                &json!({ "titleId": "forbid", "kind": "movie", "name": "Forbid" }),
            )
            .await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Forbidden
    ));

    let client = HttpClient::new(&api_url)
        .expect("admin http client")
        .header("Authorization", &format!("Bearer {ADMIN_TOKEN}"))
        .expect("admin header");
    let listed = client.capabilities().await.expect("list capabilities");
    let ids: BTreeSet<&str> = listed.iter().map(|(id, _)| id.as_str()).collect();
    assert!(!ids.contains("daemon.serve"));
    assert!(!ids.contains("daemon.mcp"));

    for case in capability_cases(&guard.import_src) {
        assert!(ids.contains(case.id), "HTTP missing {}", case.id);
        match client.invoke(case.id, &case.input).await {
            Outcome::Value(value) => {
                assert_capability_output("HTTP", case.id, case.assert_key, &value);
            }
            other => panic!("HTTP {} expected Outcome::Value, got {other:?}", case.id),
        }
    }

    for case in event_cases() {
        let mut stream = client
            .subscribe(case.id, &case.input, None, None)
            .await
            .unwrap_or_else(|e| panic!("HTTP subscribe {} failed: {e:?}", case.id));
        context.publish_event(case.event).await.expect("publish");
        let occ = tokio::time::timeout(HANG_GUARD, stream.next())
            .await
            .expect("HTTP event timeout")
            .expect("HTTP event item")
            .expect("HTTP occurrence");
        assert_eq!(occ.name, case.id);
        assert_eq!(occ.data[case.expected_key], case.expected_value);
        drop(stream);
    }

    server.close().await;
}

#[tokio::test]
async fn capnp_surface_enforces_gate_auth_and_runs_every_capability_and_event() {
    let app = build_app().expect("build app");
    let (context, _, guard) = context_with_live_fixtures().await;
    let server = capnp_server(app, context.clone());
    let served = serve_capnp(
        server,
        ServeOptions {
            address: "127.0.0.1:0".to_owned(),
            ..ServeOptions::default()
        },
    )
    .await
    .expect("serve capnp");

    let cancel = CancellationToken::new();
    let anon_client = dial(DialOptions {
        address: Some(served.address.clone()),
        mode: CapnpMode::Gate,
        bearer_token: String::new(),
        ..DialOptions::default()
    })
    .await
    .expect("dial anon capnp");
    assert!(matches!(
        anon_client.invoke("health.get", json!({}), &cancel).await,
        Outcome::Value(ref v) if v["healthy"] == json!(true)
    ));
    assert!(matches!(
        anon_client
            .invoke(
                "library.add",
                json!({ "titleId": "no", "kind": "movie", "name": "No" }),
                &cancel,
            )
            .await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Unauthenticated
    ));
    anon_client.close().await;

    let bad_dial = dial(DialOptions {
        address: Some(served.address.clone()),
        mode: CapnpMode::Gate,
        bearer_token: "invalid-token".to_owned(),
        ..DialOptions::default()
    })
    .await;
    if let Ok(bad_client) = bad_dial {
        assert!(matches!(
            bad_client.invoke("health.get", json!({}), &cancel).await,
            Outcome::CallFailure(_)
        ));
        bad_client.close().await;
    }

    let reader_client = dial(DialOptions {
        address: Some(served.address.clone()),
        mode: CapnpMode::Gate,
        bearer_token: READER_TOKEN.to_owned(),
        ..DialOptions::default()
    })
    .await
    .expect("dial reader capnp");
    assert!(matches!(
        reader_client
            .invoke("title.find", json!({ "query": "Dune" }), &cancel)
            .await,
        Outcome::Value(_)
    ));
    assert!(matches!(
        reader_client
            .invoke(
                "library.add",
                json!({ "titleId": "forbid", "kind": "movie", "name": "Forbid" }),
                &cancel
            )
            .await,
        Outcome::CallFailure(ref cf) if cf.kind == Kind::Forbidden
    ));
    reader_client.close().await;

    let client = dial(DialOptions {
        address: Some(served.address.clone()),
        mode: CapnpMode::Gate,
        bearer_token: ADMIN_TOKEN.to_owned(),
        ..DialOptions::default()
    })
    .await
    .expect("dial admin capnp");

    let listed = client.capabilities().await.expect("capnp capabilities");
    let ids: BTreeSet<&str> = listed.iter().map(|(id, _)| id.as_str()).collect();
    assert!(!ids.contains("daemon.serve"));
    assert!(!ids.contains("daemon.mcp"));

    for case in capability_cases(&guard.import_src) {
        assert!(ids.contains(case.id), "Cap'n Proto missing {}", case.id);
        match client.invoke(case.id, case.input, &cancel).await {
            Outcome::Value(value) => {
                assert_capability_output("Cap'n Proto", case.id, case.assert_key, &value);
            }
            other => panic!(
                "Cap'n Proto {} expected Outcome::Value, got {other:?}",
                case.id
            ),
        }
    }

    for case in event_cases() {
        let mut sub = client
            .subscribe(case.id, case.input, SubscribeOptions::default())
            .await
            .unwrap_or_else(|e| panic!("Cap'n Proto subscribe {} failed: {e:?}", case.id));
        context.publish_event(case.event).await.expect("publish");
        let occ = tokio::time::timeout(HANG_GUARD, sub.next())
            .await
            .expect("Cap'n Proto event timeout")
            .expect("Cap'n Proto event item")
            .expect("Cap'n Proto occurrence");
        assert_eq!(occ.name, case.id);
        assert_eq!(occ.data[case.expected_key], case.expected_value);
        sub.cancel();
    }

    client.close().await;
    served.close().await;
}

#[tokio::test]
async fn mcp_surface_enforces_auth_runs_every_capability_event_and_passes_check_mcp_skills() {
    let app = build_app().expect("build app");
    let (context, _, guard) = context_with_live_fixtures().await;
    let mcp = Arc::new(mcp_surface(app, context.clone()));
    let routes: Vec<(String, Arc<dyn Handler>)> = vec![("/mcp".to_owned(), mcp.clone())];
    let server = remote::serve("127.0.0.1:0".parse().unwrap(), routes)
        .await
        .expect("serve mcp");
    let mcp_url = format!("{}/mcp", server.url());
    let http = HyperClient::builder(TokioExecutor::new()).build_http::<Full<Bytes>>();

    let card_req = Request::builder()
        .method(Method::GET)
        .uri(format!("{mcp_url}/server-card"))
        .body(Full::new(Bytes::new()))
        .expect("card request");
    let card_res = tokio::time::timeout(HANG_GUARD, http.request(card_req))
        .await
        .expect("card response timeout")
        .expect("card response");
    assert_eq!(card_res.status(), StatusCode::OK);

    let discover = mcp_rpc(&http, &mcp_url, None, "server/discover", None, json!({})).await;
    assert!(discover["result"]["capabilities"]["tools"].is_object());
    assert!(discover["result"]["capabilities"]["resources"].is_object());

    let anon_health = mcp_rpc(
        &http,
        &mcp_url,
        None,
        "tools/call",
        Some("health.get"),
        json!({ "name": "health.get", "arguments": {} }),
    )
    .await;
    assert_eq!(
        anon_health["result"]["structuredContent"]["healthy"],
        json!(true)
    );

    let anon_tools = mcp_rpc(&http, &mcp_url, None, "tools/list", None, json!({})).await;
    let anon_names: BTreeSet<&str> = anon_tools["result"]["tools"]
        .as_array()
        .expect("anon tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert_eq!(anon_names, BTreeSet::from(["health.get"]));

    let anon_read = mcp_rpc(
        &http,
        &mcp_url,
        None,
        "tools/call",
        Some("title.find"),
        json!({ "name": "title.find", "arguments": { "query": "Dune" } }),
    )
    .await;
    assert_eq!(anon_read["error"]["code"], json!(-32602));

    let anon_write = mcp_rpc(
        &http,
        &mcp_url,
        None,
        "tools/call",
        Some("library.add"),
        json!({
            "name": "library.add",
            "arguments": { "titleId": "unauth", "kind": "movie", "name": "Unauth" }
        }),
    )
    .await;
    assert_eq!(anon_write["error"]["code"], json!(-32602));

    let reader_tools = mcp_rpc(
        &http,
        &mcp_url,
        Some(READER_TOKEN),
        "tools/list",
        None,
        json!({}),
    )
    .await;
    let reader_names: BTreeSet<&str> = reader_tools["result"]["tools"]
        .as_array()
        .expect("reader tools array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert!(reader_names.contains("health.get"));
    assert!(reader_names.contains("title.find"));
    assert!(!reader_names.contains("library.add"));

    let reader_read = mcp_rpc(
        &http,
        &mcp_url,
        Some(READER_TOKEN),
        "tools/call",
        Some("title.find"),
        json!({ "name": "title.find", "arguments": { "query": "Dune" } }),
    )
    .await;
    assert!(reader_read["result"]["structuredContent"]["items"].is_array());

    let reader_write = mcp_rpc(
        &http,
        &mcp_url,
        Some(READER_TOKEN),
        "tools/call",
        Some("library.add"),
        json!({
            "name": "library.add",
            "arguments": { "titleId": "forbid", "kind": "movie", "name": "Forbid" }
        }),
    )
    .await;
    assert_eq!(reader_write["error"]["code"], json!(-32602));

    let tools_resp = mcp_rpc(
        &http,
        &mcp_url,
        Some(ADMIN_TOKEN),
        "tools/list",
        None,
        json!({}),
    )
    .await;
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .expect("tools array");
    let tool_names: BTreeSet<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    assert!(!tool_names.contains("daemon.serve"));
    assert!(!tool_names.contains("daemon.mcp"));

    let remove_tool = tools
        .iter()
        .find(|tool| tool["name"] == "library.remove")
        .expect("library.remove tool");
    assert_eq!(remove_tool["annotations"]["destructiveHint"], json!(true));
    assert_eq!(remove_tool["annotations"]["readOnlyHint"], json!(false));

    let health_tool = tools
        .iter()
        .find(|tool| tool["name"] == "health.get")
        .expect("health.get tool");
    assert_eq!(health_tool["annotations"]["readOnlyHint"], json!(true));

    for case in capability_cases(&guard.import_src) {
        assert!(tool_names.contains(case.id), "MCP missing tool {}", case.id);
        let resp = mcp_rpc(
            &http,
            &mcp_url,
            Some(ADMIN_TOKEN),
            "tools/call",
            Some(case.id),
            json!({ "name": case.id, "arguments": case.input }),
        )
        .await;
        assert!(
            resp["result"]["isError"] != json!(true),
            "MCP tools/call {} returned error: {resp}",
            case.id
        );
        let structured = &resp["result"]["structuredContent"];
        assert_capability_output("MCP tools/call", case.id, case.assert_key, structured);
    }

    let events_resp = mcp_rpc(
        &http,
        &mcp_url,
        Some(ADMIN_TOKEN),
        "events/list",
        None,
        json!({}),
    )
    .await;
    let listed_events: BTreeSet<&str> = events_resp["result"]["events"]
        .as_array()
        .expect("events array")
        .iter()
        .map(|ev| ev["name"].as_str().expect("event name"))
        .collect();
    for case in event_cases() {
        assert!(
            listed_events.contains(case.id),
            "MCP missing event {}",
            case.id
        );

        let payload = tokio::time::timeout(HANG_GUARD, async {
            let stream_req = Request::builder()
                .method(Method::POST)
                .uri(&mcp_url)
                .header(header::AUTHORIZATION, format!("Bearer {ADMIN_TOKEN}"))
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .header("mcp-protocol-version", "2026-07-28")
                .header("mcp-method", "events/stream")
                .header("mcp-name", case.id)
                .body(Full::new(Bytes::from(
                    json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "events/stream",
                        "params": {
                            "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" },
                            "name": case.id,
                            "arguments": case.input
                        }
                    })
                    .to_string(),
                )))
                .expect("events/stream request");
            let response = http
                .request(stream_req)
                .await
                .expect("events/stream response");
            assert_eq!(response.status(), StatusCode::OK);
            let mut body = response.into_body();
            let mut buffer = String::new();
            let mut active_seen = false;

            loop {
                let frame = body
                    .frame()
                    .await
                    .expect("MCP SSE frame")
                    .expect("MCP SSE chunk");
                if let Ok(bytes) = frame.into_data() {
                    buffer.push_str(&String::from_utf8_lossy(&bytes));
                    while let Some(pos) = buffer.find("\n\n") {
                        let block = buffer[..pos].to_owned();
                        buffer.drain(..pos + 2);
                        for line in block.lines() {
                            if let Some(raw) = line.strip_prefix("data: ")
                                && let Ok(msg) = serde_json::from_str::<Value>(raw)
                            {
                                match msg["method"].as_str() {
                                    Some("notifications/events/active") if !active_seen => {
                                        active_seen = true;
                                        context
                                            .publish_event(case.event.clone())
                                            .await
                                            .expect("publish mcp event");
                                    }
                                    Some("notifications/events/event") => {
                                        return msg["params"]["data"].clone();
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("MCP SSE whole-operation timeout for {}", case.id));

        assert_eq!(
            payload[case.expected_key], case.expected_value,
            "MCP event {} mismatch: {payload}",
            case.id
        );
    }

    let catalog_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../catalog/rustarrr.acidcat.json");
    let script = r#"
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { pathToFileURL } from "node:url";

const bin = process.env.PATH.split(":").map((d) => join(d, "acid-cat")).find((p) => existsSync(p));
if (!bin) throw new Error("acid-cat binary not found on PATH");
const mod = await import(pathToFileURL(join(dirname(bin), "..", "@acid-cat", "cli", "dist", "index.js")).href);
const catalog = JSON.parse(readFileSync(process.env.CATALOG_PATH, "utf8"));
const checks = await mod.checkMcpSkills(process.env.MCP_URL, catalog, process.env.TARGET);
const failed = checks.filter((c) => !c.passed || c.warning);
console.log(JSON.stringify({ total: checks.length, failed }));
if (checks.length === 0 || failed.length > 0) process.exit(1);
"#;

    let mut child = AsyncCommand::new("pnpm")
        .args([
            "dlx",
            "--package=@acid-cat/cli@0.50.0",
            "node",
            "--input-type=module",
            "-e",
            script,
        ])
        .env("MCP_URL", &mcp_url)
        .env("CATALOG_PATH", &catalog_path)
        .env("TARGET", TARGET_MCP)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn checkMcpSkills");

    let mut stdout_pipe = child.stdout.take().expect("child stdout");
    let mut stderr_pipe = child.stderr.take().expect("child stderr");
    let wait_res = tokio::time::timeout(SUBPROCESS_GUARD, async {
        let mut stdout_buf = Vec::new();
        let mut stderr_buf = Vec::new();
        let (status, _, _) = tokio::try_join!(
            child.wait(),
            tokio::io::AsyncReadExt::read_to_end(&mut stdout_pipe, &mut stdout_buf),
            tokio::io::AsyncReadExt::read_to_end(&mut stderr_pipe, &mut stderr_buf),
        )?;
        Ok::<_, std::io::Error>((status, stdout_buf, stderr_buf))
    })
    .await;

    let (status, stdout_buf, stderr_buf) = match wait_res {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => panic!("checkMcpSkills IO error: {error}"),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            panic!("checkMcpSkills timed out after {SUBPROCESS_GUARD:?}");
        }
    };

    let stdout_text = String::from_utf8_lossy(&stdout_buf);
    assert!(
        status.success(),
        "checkMcpSkills failed:\nstdout: {stdout_text}\nstderr: {}",
        String::from_utf8_lossy(&stderr_buf)
    );
    let report_line = stdout_text
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .unwrap_or_else(|| panic!("missing checkMcpSkills JSON report in stdout: {stdout_text}"));
    let report: Value = serde_json::from_str(report_line).expect("parse checkMcpSkills report");
    assert!(
        report["total"].as_u64().unwrap_or(0) > 0,
        "expected non-empty checkMcpSkills checks: {report}"
    );
    assert_eq!(report["failed"], json!([]));

    mcp.close().await;
    server.close().await;
}

async fn mcp_rpc(
    client: &HyperClient<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
    url: &str,
    bearer_token: Option<&str>,
    method: &str,
    name: Option<&str>,
    params: Value,
) -> Value {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(url)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(token) = bearer_token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(name) = name {
        builder = builder.header("mcp-name", name);
    }
    let mut params_obj = params.as_object().cloned().unwrap_or_default();
    params_obj.insert(
        "_meta".to_owned(),
        json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28" }),
    );
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params_obj
    });
    let req = builder
        .body(Full::new(Bytes::from(body.to_string())))
        .expect("build mcp rpc request");
    let (status, bytes) = tokio::time::timeout(HANG_GUARD, async {
        let resp = client.request(req).await.expect("send mcp rpc");
        let status = resp.status();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("read mcp body")
            .to_bytes();
        (status, bytes)
    })
    .await
    .expect("mcp rpc timeout");
    assert_eq!(
        status,
        StatusCode::OK,
        "MCP {method} non-200 status: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).expect("parse mcp json")
}
