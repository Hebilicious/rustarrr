use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use proptest::prelude::*;
use rustarrr_app::AppContext;
use rustarrr_app::config::{RedactedUrl, RustarrrConfig, StreamsSectionConfig};
use rustarrr_app::schema::{CachedStream, StreamFindFailure, StreamFindInput, TitleFindInput};
use rustarrr_app::streams::{
    StreamAddon, StreamResolver, normalize_imdb_id, parse_human_size_bytes,
};
use rustarrr_domain::{
    DownloadClient, DownloadProtocol, Episode, ExtensionError, ExternalIds,
    MediaKind as DomainMediaKind, MetadataMatch, MetadataQuery, MetadataSource, Season, Title,
    TitleMetadata,
};
use rustarrr_download::{DownloadOrchestrator, RealDebridClient, RealDebridConfig};
use rustarrr_meta::{MetadataRouter, MetadataRouterConfig, SurrealMetadataCache};
use rustarrr_store::{MetadataCacheEntry, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::Notify;

async fn spawn_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock server");
    let addr = listener.local_addr().expect("mock addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), handle)
}

struct StubMetadataSource {
    search_matches: Vec<MetadataMatch>,
    detail_titles: Vec<TitleMetadata>,
}

impl MetadataSource for StubMetadataSource {
    fn id(&self) -> &str {
        "stub-meta"
    }

    fn search<'life0, 'life1, 'async_trait>(
        &'life0 self,
        query: &'life1 MetadataQuery,
    ) -> Pin<
        Box<dyn Future<Output = Result<Vec<MetadataMatch>, ExtensionError>> + Send + 'async_trait>,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let needle = query.text.to_ascii_lowercase();
        let kind = query.kind;
        let out: Vec<MetadataMatch> = self
            .search_matches
            .iter()
            .filter(|m| {
                m.name.to_ascii_lowercase().contains(&needle) && kind.is_none_or(|k| k == m.kind)
            })
            .cloned()
            .collect();
        Box::pin(async move { Ok(out) })
    }

    fn fetch_title<'life0, 'life1, 'async_trait>(
        &'life0 self,
        ids: &'life1 ExternalIds,
        kind: DomainMediaKind,
    ) -> Pin<Box<dyn Future<Output = Result<TitleMetadata, ExtensionError>> + Send + 'async_trait>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        let matched = self
            .detail_titles
            .iter()
            .find(|m| {
                m.kind == kind
                    && ((ids.tmdb.is_some() && ids.tmdb == m.external_ids.tmdb)
                        || (ids.tvdb.is_some() && ids.tvdb == m.external_ids.tvdb)
                        || (ids.imdb.is_some() && ids.imdb == m.external_ids.imdb))
            })
            .cloned();
        Box::pin(async move {
            match matched {
                Some(m) => Ok(m),
                None => Err(ExtensionError::NotFound {
                    message: "title not found".to_owned(),
                }),
            }
        })
    }
}

proptest! {
    #[test]
    fn stream_addon_and_cached_stream_redaction_never_leaks_tokens(
        path_token in "[A-Za-z0-9]{10,24}",
        query_token in "[A-Za-z0-9]{10,24}",
        imdb_digits in "[0-9]{7,8}",
    ) {
        let raw_manifest = format!(
            "https://addon.example.invalid/providers=yts,eztv|realdebrid={path_token}/manifest.json?apikey={query_token}"
        );
        let raw_base = format!(
            "https://addon.example.invalid/providers=yts,eztv|realdebrid={path_token}/?apikey={query_token}"
        );
        let a = StreamAddon::parse(&RedactedUrl::new(&raw_manifest)).expect("parse manifest url");
        let b = StreamAddon::parse(&RedactedUrl::new(&raw_base)).expect("parse base url");

        let debug_out = format!("{a:?}");
        prop_assert!(!debug_out.contains(&path_token));
        prop_assert!(!debug_out.contains(&query_token));
        prop_assert!(!a.redacted_url().contains(&path_token));
        prop_assert!(!a.redacted_url().contains(&query_token));
        prop_assert!(!a.provider_label().contains(&path_token));
        prop_assert!(!a.provider_label().contains(&query_token));
        prop_assert_eq!(a.provider_label(), "addon.example.invalid");

        let imdb = format!("tt{imdb_digits}");
        let req_a = a
            .stream_request_url(DomainMediaKind::Movie, &imdb, None, None)
            .expect("movie stream url");
        let req_b = b
            .stream_request_url(DomainMediaKind::Movie, &imdb, None, None)
            .expect("movie stream url b");
        prop_assert_eq!(req_a.as_str(), req_b.as_str());
        let expected_suffix = format!("/stream/movie/{imdb}.json");
        prop_assert!(req_a.path().ends_with(&expected_suffix));

        let scrubbed = a.scrub(&format!("err accessing {raw_manifest}"));
        prop_assert!(!scrubbed.contains(&path_token));
        prop_assert!(!scrubbed.contains(&query_token));

        let cached_stream = CachedStream {
            stream_id: "stream-1".to_owned(),
            url: format!("https://play.example.invalid/{path_token}/video.mkv?token={query_token}"),
            quality: "1080p WEB-DL".to_owned(),
            audio: "EAC3 5.1".to_owned(),
            size_bytes: 1_000,
            cached: true,
            provider: a.provider_label().to_owned(),
        };
        let stream_debug = format!("{cached_stream:?}");
        prop_assert!(!stream_debug.contains(&path_token));
        prop_assert!(!stream_debug.contains(&query_token));
    }
}

#[test]
fn stream_helpers_normalize_imdb_ids_and_human_sizes() {
    assert_eq!(normalize_imdb_id("tt0133093"), Some("tt0133093".to_owned()));
    assert_eq!(
        normalize_imdb_id("imdb:TT0133093"),
        Some("tt0133093".to_owned())
    );
    assert_eq!(normalize_imdb_id("tmdb:603"), None);
    assert_eq!(normalize_imdb_id("tt12/../../etc"), None);

    assert_eq!(
        parse_human_size_bytes("Movie.2024.2160p\n👤 55 💾 24.3 GB ⚙️ YTS"),
        Some(24_300_000_000)
    );
    assert_eq!(parse_human_size_bytes("📦 2 GiB"), Some(2_147_483_648));
    assert_eq!(parse_human_size_bytes("850 MB"), Some(850_000_000));
    assert_eq!(parse_human_size_bytes("1080p DDP5.1"), None);
}

#[tokio::test]
async fn stream_find_fans_out_caches_isolates_episodes_and_refreshes_expired_or_partial_results() {
    let fail_a = Arc::new(AtomicBool::new(false));
    let fail_b = Arc::new(AtomicBool::new(false));
    let fail_a_m = Arc::clone(&fail_a);
    let fail_b_m = Arc::clone(&fail_b);

    let addon_a = Router::new()
        .route(
            "/providers=yts,eztv|realdebrid=SECRET_ALPHA_TOKEN/stream/movie/{id}",
            get(move |AxumPath(id): AxumPath<String>| {
                let fail = Arc::clone(&fail_a_m);
                async move {
                    if fail.load(Ordering::SeqCst) {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({ "err": "down" })));
                    }
                    if id == "tt0133093.json" {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "streams": [
                                    {
                                        "name": "[RD+] Torrentio\n4K DV",
                                        "title": "The.Matrix.1999.2160p.WEB-DL.DDP5.1.Atmos.DV.H.265-FLUX.mkv\n👤 90 💾 18.4 GB",
                                        "url": "https://cdn-a.example.invalid/streams/matrix-4k.mkv",
                                        "behaviorHints": {
                                            "filename": "The.Matrix.1999.2160p.WEB-DL.DDP5.1.Atmos.DV.H.265-FLUX.mkv",
                                            "videoSize": 19_756_849_562u64
                                        }
                                    }
                                ]
                            })),
                        )
                    } else {
                        (StatusCode::OK, Json(json!({ "streams": [] })))
                    }
                }
            }),
        )
        .route(
            "/providers=yts,eztv|realdebrid=SECRET_ALPHA_TOKEN/stream/series/{id}",
            get(move |AxumPath(id): AxumPath<String>| async move {
                match id.as_str() {
                    "tt0944947:1:2.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "[RD+] AddonA",
                                "title": "Show.S01E02.1080p.BluRay.DTS-HD.MA.5.1.x264-GRP.mkv\n💾 3.2 GB",
                                "url": "https://cdn-a.example.invalid/streams/s01e02.mkv"
                            }]
                        })),
                    ),
                    "tt0944947:1:3.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "[RD+] AddonA",
                                "title": "Show.S01E03.720p.HDTV.AAC.2.0-GRP.mkv\n💾 1.1 GB",
                                "url": "https://cdn-a.example.invalid/streams/s01e03.mkv"
                            }]
                        })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "streams": [] }))),
                }
            }),
        );

    let addon_b = Router::new().route(
        "/cfg-SECRET_BETA_TOKEN/stream/movie/{id}",
        get(move |AxumPath(id): AxumPath<String>| {
            let fail = Arc::clone(&fail_b_m);
            async move {
                if fail.load(Ordering::SeqCst) {
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "err": "down" })));
                }
                match id.as_str() {
                    "tt0133093.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [
                                {
                                    "name": "[RD+] Comet",
                                    "description": "The.Matrix.1999.1080p.BluRay.EAC3.5.1-GRP.mkv\n📦 6.5 GB",
                                    "url": "https://cdn-b.example.invalid/streams/matrix-1080p.mkv"
                                }
                            ]
                        })),
                    ),
                    "tt0234215.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [
                                {
                                    "name": "[RD+] Comet",
                                    "description": "Reloaded.2003.1080p.WEB-DL.AAC.2.0.mkv\n📦 5.0 GB",
                                    "url": "https://cdn-b.example.invalid/streams/reloaded.mkv"
                                }
                            ]
                        })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "streams": [] }))),
                }
            }
        }),
    );

    let (base_a, handle_a) = spawn_router(addon_a).await;
    let (base_b, handle_b) = spawn_router(addon_b).await;

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let now = Utc::now();
    store
        .upsert_title(&Title {
            id: "movie-matrix".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "The Matrix".to_owned(),
            sort_name: "matrix".to_owned(),
            year: Some(1999),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                imdb: Some("tt0133093".to_owned()),
                tmdb: Some(603),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: now,
        })
        .await
        .expect("seed movie");

    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![
                RedactedUrl::new(format!(
                    "{base_a}/providers=yts,eztv|realdebrid=SECRET_ALPHA_TOKEN/manifest.json"
                )),
                RedactedUrl::new(format!("{base_b}/cfg-SECRET_BETA_TOKEN/")),
            ],
            cache_ttl_secs: 600,
            request_timeout_secs: 5,
            max_concurrency: 4,
        })
        .expect("build stream resolver"),
    );

    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_stream_resolver(resolver);

    let out = ctx
        .stream_find(StreamFindInput {
            title_id: "movie-matrix".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("movie stream.find");
    assert_eq!(out.title_id, "movie-matrix");
    assert_eq!(out.streams.len(), 2);
    assert_eq!(
        out.streams[0].url,
        "https://cdn-a.example.invalid/streams/matrix-4k.mkv"
    );
    assert!(out.streams[0].quality.contains("2160p"));
    assert!(out.streams[0].quality.contains("WEB-DL"));
    assert!(out.streams[0].quality.contains("Dolby Vision"));
    assert_eq!(out.streams[0].audio, "EAC3 5.1 Atmos");
    assert_eq!(out.streams[0].size_bytes, 19_756_849_562);
    assert!(out.streams[0].cached);
    assert_eq!(
        out.streams[1].url,
        "https://cdn-b.example.invalid/streams/matrix-1080p.mkv"
    );
    assert_eq!(out.streams[1].quality, "1080p BluRay");
    assert_eq!(out.streams[1].audio, "EAC3 5.1");
    assert_eq!(out.streams[1].size_bytes, 6_500_000_000);
    for stream in &out.streams {
        assert!(!stream.provider.contains("SECRET_ALPHA_TOKEN"));
        assert!(!stream.provider.contains("SECRET_BETA_TOKEN"));
    }

    fail_a.store(true, Ordering::SeqCst);
    fail_b.store(true, Ordering::SeqCst);
    let cached_direct = ctx
        .stream_find(StreamFindInput {
            title_id: "imdb:tt0133093".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("direct imdb must succeed from cache while addons are down");
    assert_eq!(cached_direct.streams, out.streams);

    store
        .put_metadata_cache(&MetadataCacheEntry {
            namespace: "streams".to_owned(),
            cache_key: "imdb:tt0133093".to_owned(),
            payload: serde_json::to_string(&Vec::<CachedStream>::new()).expect("empty vec"),
            cached_at: now - ChronoDuration::hours(2),
            expires_at: now - ChronoDuration::hours(1),
        })
        .await
        .expect("seed expired cache");
    fail_a.store(false, Ordering::SeqCst);
    fail_b.store(false, Ordering::SeqCst);
    let refreshed = ctx
        .stream_find(StreamFindInput {
            title_id: "imdb:tt0133093".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("expired cache entry must refresh from addons");
    assert_eq!(refreshed.streams.len(), 2);

    fail_b.store(true, Ordering::SeqCst);
    let partial = ctx
        .stream_find(StreamFindInput {
            title_id: "tt0234215".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("partial addon failure returns healthy addon result");
    assert!(partial.streams.is_empty());

    fail_b.store(false, Ordering::SeqCst);
    let recovered = ctx
        .stream_find(StreamFindInput {
            title_id: "tt0234215".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("partial failure must not poison negative cache");
    assert_eq!(recovered.streams.len(), 1);
    assert_eq!(
        recovered.streams[0].url,
        "https://cdn-b.example.invalid/streams/reloaded.mkv"
    );

    let ep2 = ctx
        .stream_find(StreamFindInput {
            title_id: "tt0944947".to_owned(),
            season: Some(1),
            episode: Some(2),
        })
        .await
        .expect("s01e02 streams");
    assert_eq!(ep2.streams.len(), 1);
    assert_eq!(
        ep2.streams[0].url,
        "https://cdn-a.example.invalid/streams/s01e02.mkv"
    );
    assert_eq!(ep2.streams[0].quality, "1080p BluRay");
    assert_eq!(ep2.streams[0].audio, "DTS-HD MA 5.1");
    assert_eq!(ep2.streams[0].size_bytes, 3_200_000_000);

    let ep3 = ctx
        .stream_find(StreamFindInput {
            title_id: "tt0944947".to_owned(),
            season: Some(1),
            episode: Some(3),
        })
        .await
        .expect("s01e03 streams");
    assert_eq!(ep3.streams.len(), 1);
    assert_eq!(
        ep3.streams[0].url,
        "https://cdn-a.example.invalid/streams/s01e03.mkv"
    );
    assert_eq!(ep3.streams[0].quality, "720p HDTV");
    assert_eq!(ep3.streams[0].audio, "AAC 2.0");

    handle_a.abort();
    handle_b.abort();
}

#[tokio::test]
async fn stream_find_resolves_real_debrid_episode_links_and_rejects_unplayable_magnets() {
    let hash_instant_only = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let hash_pack = "cccccccccccccccccccccccccccccccccccccccc";
    let hash_unnumbered = "dddddddddddddddddddddddddddddddddddddddd";
    let hash_info_fail = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let fail_unrestrict = Arc::new(AtomicBool::new(false));
    let fail_unrestrict_c = Arc::clone(&fail_unrestrict);
    let malformed_rd = Arc::new(AtomicBool::new(false));
    let malformed_rd_c = Arc::clone(&malformed_rd);

    let addon_router = Router::new()
        .route(
            "/stream/movie/{id}",
            get(move |AxumPath(id): AxumPath<String>| async move {
                match id.as_str() {
                    "tt1160419.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "P2P Addon",
                                "title": "Dune.2021.2160p.Remux.TrueHD.7.1.Atmos-GRP.mkv",
                                "infoHash": hash_instant_only
                            }]
                        })),
                    ),
                    "tt1160420.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "[RD+] Direct",
                                "title": "Direct.Movie.2024.1080p.WEB-DL.mkv",
                                "url": "https://cdn.example.invalid/direct.mkv"
                            }]
                        })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "streams": [] }))),
                }
            }),
        )
        .route(
            "/stream/series/{id}",
            get(move |AxumPath(id): AxumPath<String>| async move {
                match id.as_str() {
                    "tt3000001:1:2.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "Pack Addon",
                                "title": "Show.S01.1080p.WEB-DL.EAC3.5.1-GRP",
                                "infoHash": hash_pack
                            }]
                        })),
                    ),
                    "tt3000001:1:3.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "Pack Addon",
                                "title": "Show.S01.1080p.WEB-DL.EAC3.5.1-GRP",
                                "infoHash": hash_pack
                            }]
                        })),
                    ),
                    "tt3000002:1:2.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "FileIdx Addon",
                                "title": "Show.S01.1080p.WEB-DL",
                                "infoHash": hash_unnumbered,
                                "fileIdx": 1
                            }]
                        })),
                    ),
                    "tt3000003:1:3.json" => (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "InfoFail Addon",
                                "title": "Show.S01.1080p.WEB-DL",
                                "infoHash": hash_info_fail
                            }]
                        })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "streams": [] }))),
                }
            }),
        );

    let rd_router = Router::new()
        .route(
            "/torrents/instantAvailability/{*hashes}",
            get(move |AxumPath(hashes): AxumPath<String>| async move {
                if hashes.contains(hash_pack) || hashes.contains(hash_info_fail) {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "error": "disabled_endpoint", "error_code": 37 })),
                    );
                }
                if hashes.contains(hash_unnumbered) {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            hash_unnumbered: {
                                "rd": [{
                                    "1": { "filename": "disc1_track_a.mkv", "filesize": 4_100_000_000u64 },
                                    "2": { "filename": "disc1_track_b.mkv", "filesize": 3_700_000_000u64 }
                                }]
                            }
                        })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        hash_instant_only: {
                            "rd": [{
                                "1": {
                                    "filename": "Dune.2021.2160p.Remux.TrueHD.7.1.Atmos-GRP.mkv",
                                    "filesize": 62_000_000_000u64
                                }
                            }]
                        }
                    })),
                )
            }),
        )
        .route(
            "/torrents",
            get(move || async move {
                (
                    StatusCode::OK,
                    Json(json!([
                        {
                            "id": "rd-pack-1",
                            "filename": "Show.S01.1080p.WEB-DL",
                            "hash": hash_pack,
                            "bytes": 8_000_000_000u64,
                            "status": "downloaded",
                            "progress": 100.0,
                            "files": [],
                            "links": [
                                "https://real-debrid.invalid/d/EP1",
                                "https://real-debrid.invalid/d/EP2"
                            ]
                        },
                        {
                            "id": "rd-unnumbered-1",
                            "filename": "Unnumbered.Disc.Pack",
                            "hash": hash_unnumbered,
                            "bytes": 7_800_000_000u64,
                            "status": "downloaded",
                            "progress": 100.0,
                            "files": [],
                            "links": [
                                "https://real-debrid.invalid/d/TRACK_A",
                                "https://real-debrid.invalid/d/TRACK_B"
                            ]
                        },
                        {
                            "id": "rd-fail-1",
                            "filename": "Single.Unverified.Episode",
                            "hash": hash_info_fail,
                            "bytes": 2_000_000_000u64,
                            "status": "downloaded",
                            "progress": 100.0,
                            "files": [],
                            "links": ["https://real-debrid.invalid/d/WRONG_EP1"]
                        }
                    ])),
                )
            }),
        )
        .route(
            "/torrents/info/rd-pack-1",
            get(move || async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "rd-pack-1",
                        "filename": "Show.S01.1080p.WEB-DL",
                        "hash": hash_pack,
                        "bytes": 8_000_000_000u64,
                        "status": "downloaded",
                        "progress": 100.0,
                        "files": [
                            { "id": 1, "path": "/Show.S01E01.1080p.WEB-DL.mkv", "bytes": 4_000_000_000u64, "selected": 1 },
                            { "id": 2, "path": "/readme.nfo", "bytes": 512u64, "selected": 0 },
                            { "id": 3, "path": "/Show.S01E02.1080p.WEB-DL.mkv", "bytes": 4_000_000_000u64, "selected": 1 }
                        ],
                        "links": [
                            "https://real-debrid.invalid/d/EP1",
                            "https://real-debrid.invalid/d/EP2"
                        ]
                    })),
                )
            }),
        )
        .route(
            "/torrents/info/rd-unnumbered-1",
            get(move || async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "rd-unnumbered-1",
                        "filename": "Unnumbered.Disc.Pack",
                        "hash": hash_unnumbered,
                        "bytes": 7_800_000_000u64,
                        "status": "downloaded",
                        "progress": 100.0,
                        "files": [
                            { "id": 1, "path": "/disc1_track_a.mkv", "bytes": 4_100_000_000u64, "selected": 1 },
                            { "id": 2, "path": "/disc1_track_b.mkv", "bytes": 3_700_000_000u64, "selected": 1 }
                        ],
                        "links": [
                            "https://real-debrid.invalid/d/TRACK_A",
                            "https://real-debrid.invalid/d/TRACK_B"
                        ]
                    })),
                )
            }),
        )
        .route(
            "/torrents/info/rd-fail-1",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "rd info failure" })),
                )
            }),
        )
        .route(
            "/unrestrict/link",
            post(move |body: String| {
                let fail = Arc::clone(&fail_unrestrict_c);
                let malformed = Arc::clone(&malformed_rd_c);
                async move {
                    if malformed.load(Ordering::SeqCst) {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": "u1",
                                "filename": "track.mkv",
                                "filesize": "RD_MALFORMED_SECRET_VALUE",
                                "download": "https://cdn.real-debrid.invalid/direct/bad.mkv"
                            })),
                        );
                    }
                    if fail.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "error": "rd down", "error_code": 19 })),
                        );
                    }
                    let (direct, size) = if body.contains("TRACK_B") {
                        (
                            "https://cdn.real-debrid.invalid/direct/track_b.mkv",
                            3_700_000_000u64,
                        )
                    } else if body.contains("EP2") {
                        (
                            "https://cdn.real-debrid.invalid/direct/s01e02.mkv",
                            4_000_000_000u64,
                        )
                    } else {
                        (
                            "https://cdn.real-debrid.invalid/direct/s01e01.mkv",
                            4_100_000_000u64,
                        )
                    };
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "u1",
                            "filename": "episode.mkv",
                            "filesize": size,
                            "download": direct
                        })),
                    )
                }
            }),
        );

    let (addon_base, addon_handle) = spawn_router(addon_router).await;
    let (rd_base, rd_handle) = spawn_router(rd_router).await;

    let tmp = TempDir::new().expect("tempdir");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("RD_SECRET_TOKEN_123", tmp.path())
                .with_base_url(&rd_base)
                .with_allow_insecure_http_for_tests(true),
        )
        .expect("rd client"),
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((*store).clone(), tmp.path()).with_real_debrid(Arc::clone(&rd)),
    );
    let mut clients: HashMap<DownloadProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    clients.insert(DownloadProtocol::RealDebrid, rd);

    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![RedactedUrl::new(&addon_base)],
            cache_ttl_secs: 600,
            request_timeout_secs: 5,
            max_concurrency: 4,
        })
        .expect("resolver"),
    );

    let ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_download_backend(orch, clients)
        .with_stream_resolver(resolver);

    let instant_only = ctx
        .stream_find(StreamFindInput {
            title_id: "tt1160419".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("instantAvailability without downloaded link");
    assert_eq!(instant_only.streams.len(), 1);
    assert!(
        !instant_only.streams[0].cached,
        "magnet URI without playable HTTP link must not report cached=true"
    );
    assert_eq!(instant_only.streams[0].size_bytes, 62_000_000_000);

    let ep2 = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000001".to_owned(),
            season: Some(1),
            episode: Some(2),
        })
        .await
        .expect("season pack episode 2");
    assert_eq!(ep2.streams.len(), 1);
    assert!(ep2.streams[0].cached);
    assert_eq!(
        ep2.streams[0].url,
        "https://cdn.real-debrid.invalid/direct/s01e02.mkv"
    );
    assert_eq!(ep2.streams[0].provider, "real_debrid");
    assert_eq!(ep2.streams[0].size_bytes, 4_000_000_000);

    let ep3_missing = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000001".to_owned(),
            season: Some(1),
            episode: Some(3),
        })
        .await
        .expect("missing episode in pack must not select episode 1");
    assert_eq!(ep3_missing.streams.len(), 1);
    assert!(!ep3_missing.streams[0].cached);

    let by_file_idx = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000002".to_owned(),
            season: Some(1),
            episode: Some(2),
        })
        .await
        .expect("fileIdx selection on unnumbered disc tracks");
    assert!(by_file_idx.streams[0].cached);
    assert_eq!(
        by_file_idx.streams[0].url,
        "https://cdn.real-debrid.invalid/direct/track_b.mkv"
    );
    assert_eq!(
        by_file_idx.streams[0].size_bytes, 3_700_000_000,
        "selected episode size must replace pack aggregate size from instantAvailability"
    );

    let info_fail = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000003".to_owned(),
            season: Some(1),
            episode: Some(3),
        })
        .await
        .expect_err("failed torrent_info must not return unverified summary link");
    assert!(matches!(
        info_fail,
        StreamFindFailure::DebridUnavailable { .. }
    ));

    store
        .delete_metadata_cache("streams", "imdb:tt3000002:s1:e2")
        .await
        .expect("clear cache");
    malformed_rd.store(true, Ordering::SeqCst);
    let malformed_err = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000002".to_owned(),
            season: Some(1),
            episode: Some(2),
        })
        .await
        .expect_err("malformed RD JSON must fail DebridUnavailable without echoing value");
    match malformed_err {
        StreamFindFailure::DebridUnavailable { message } => {
            assert!(!message.contains("RD_MALFORMED_SECRET_VALUE"));
            assert!(message.contains("invalid JSON"));
        }
        other => panic!("expected DebridUnavailable, got {other:?}"),
    }
    malformed_rd.store(false, Ordering::SeqCst);

    fail_unrestrict.store(true, Ordering::SeqCst);
    let err = ctx
        .stream_find(StreamFindInput {
            title_id: "tt3000002".to_owned(),
            season: Some(1),
            episode: Some(2),
        })
        .await
        .expect_err("failed RD unrestrict with no playable stream must fail DebridUnavailable");
    assert!(matches!(err, StreamFindFailure::DebridUnavailable { .. }));

    let _ = ctx
        .stream_find(StreamFindInput {
            title_id: "tt1160420".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("direct URL stream skips RD");
    let health = ctx.health_get().await.expect("health.get");
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component == "streams:debrid"),
        "skipped RD check must not clear an existing degraded streams:debrid health issue"
    );

    addon_handle.abort();
    rd_handle.abort();
}

#[tokio::test]
async fn title_find_joins_library_status_resolves_missing_imdb_and_bounds_concurrency() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak_in_flight = Arc::new(AtomicUsize::new(0));
    let total_requests = Arc::new(AtomicUsize::new(0));
    let fail_addons = Arc::new(AtomicBool::new(false));
    let gate_enabled = Arc::new(AtomicBool::new(true));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let make_addon = |in_flight: Arc<AtomicUsize>,
                      peak: Arc<AtomicUsize>,
                      total: Arc<AtomicUsize>,
                      fail: Arc<AtomicBool>,
                      gate: Arc<AtomicBool>,
                      entered: Arc<Notify>,
                      release: Arc<Notify>| {
        Router::new()
            .route(
                "/stream/movie/{id}",
                get(move |AxumPath(id): AxumPath<String>| {
                    let in_flight = Arc::clone(&in_flight);
                    let peak = Arc::clone(&peak);
                    let total = Arc::clone(&total);
                    let fail = Arc::clone(&fail);
                    let gate = Arc::clone(&gate);
                    let entered = Arc::clone(&entered);
                    let release = Arc::clone(&release);
                    async move {
                        total.fetch_add(1, Ordering::SeqCst);
                        let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(cur, Ordering::SeqCst);
                        if gate.load(Ordering::SeqCst) {
                            let waiter = release.notified();
                            entered.notify_one();
                            waiter.await;
                        }
                        let resp = if fail.load(Ordering::SeqCst) {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "err": "down" })),
                            )
                        } else {
                            match id.as_str() {
                                "tt2000001.json" => (
                                    StatusCode::OK,
                                    Json(json!({
                                        "streams": [{
                                            "name": "[RD+] Mock",
                                            "title": "Horizon.One.2024.1080p.WEB-DL.EAC3.5.1.mkv\n💾 4.2 GB",
                                            "url": "https://cdn.example.invalid/horizon-1.mkv"
                                        }]
                                    })),
                                ),
                                "tt2000002.json" => (
                                    StatusCode::OK,
                                    Json(json!({
                                        "streams": [{
                                            "name": "[RD download] Mock",
                                            "title": "Horizon.Two.2024.1080p.WEB-DL.mkv",
                                            "url": "https://cdn.example.invalid/horizon-2-uncached.mkv",
                                            "behaviorHints": { "cached": false }
                                        }]
                                    })),
                                ),
                                "tt2000003.json" => (
                                    StatusCode::OK,
                                    Json(json!({
                                        "streams": [{
                                            "name": "[RD+] Mock",
                                            "title": "Horizon.Three.2025.2160p.WEB-DL.EAC3.5.1.mkv\n💾 12 GB",
                                            "url": "https://cdn.example.invalid/horizon-3.mkv"
                                        }]
                                    })),
                                ),
                                _ => (StatusCode::OK, Json(json!({ "streams": [] }))),
                            }
                        };
                        in_flight.fetch_sub(1, Ordering::SeqCst);
                        resp
                    }
                }),
            )
            .route(
                "/stream/series/{id}",
                get(|AxumPath(id): AxumPath<String>| async move {
                    if id == "tt2000004:1:1.json" {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "streams": [{
                                    "name": "[RD+] Mock",
                                    "title": "Horizon.Series.S01E01.1080p.WEB-DL.mkv\n💾 1.5 GB",
                                    "url": "https://cdn.example.invalid/horizon-s01e01.mkv"
                                }]
                            })),
                        )
                    } else {
                        (StatusCode::OK, Json(json!({ "streams": [] })))
                    }
                }),
            )
    };

    let (base_1, handle_1) = spawn_router(make_addon(
        Arc::clone(&in_flight),
        Arc::clone(&peak_in_flight),
        Arc::clone(&total_requests),
        Arc::clone(&fail_addons),
        Arc::clone(&gate_enabled),
        Arc::clone(&entered),
        Arc::clone(&release),
    ))
    .await;
    let (base_2, handle_2) = spawn_router(make_addon(
        Arc::clone(&in_flight),
        Arc::clone(&peak_in_flight),
        Arc::clone(&total_requests),
        Arc::clone(&fail_addons),
        Arc::clone(&gate_enabled),
        Arc::clone(&entered),
        Arc::clone(&release),
    ))
    .await;

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let now = Utc::now();

    store
        .upsert_title(&Title {
            id: "lib-monitored".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Horizon One".to_owned(),
            sort_name: "horizon one".to_owned(),
            year: Some(2024),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tmdb: Some(2001),
                imdb: Some("tt2000001".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: now,
        })
        .await
        .expect("seed monitored movie");

    store
        .upsert_title(&Title {
            id: "lib-unmonitored".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Horizon Two".to_owned(),
            sort_name: "horizon two".to_owned(),
            year: Some(2024),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tmdb: Some(2002),
                imdb: Some("tt2000002".to_owned()),
                ..ExternalIds::default()
            },
            monitored: false,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: now,
        })
        .await
        .expect("seed unmonitored movie");

    store
        .upsert_title(&Title {
            id: "lib-series".to_owned(),
            kind: DomainMediaKind::Series,
            name: "Horizon Series".to_owned(),
            sort_name: "horizon series".to_owned(),
            year: Some(2024),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tvdb: Some(2004),
                imdb: Some("tt2000004".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: Some(1),
            added_at: now,
        })
        .await
        .expect("seed series");
    store
        .upsert_season(&Season {
            id: "season-1".to_owned(),
            title_id: "lib-series".to_owned(),
            season_number: 1,
            monitored: true,
        })
        .await
        .expect("seed season");
    store
        .upsert_episode(
            "season-1",
            &Episode {
                id: "ep-1".to_owned(),
                title_id: "lib-series".to_owned(),
                season_number: 1,
                episode_number: 1,
                absolute_number: Some(1),
                name: Some("Pilot".to_owned()),
                air_date: None,
                monitored: true,
                canon_status: rustarrr_domain::CanonStatus::Canon,
            },
        )
        .await
        .expect("seed episode");

    let meta_source: Arc<dyn MetadataSource> = Arc::new(StubMetadataSource {
        search_matches: vec![MetadataMatch {
            name: "Horizon Three".to_owned(),
            kind: DomainMediaKind::Movie,
            year: Some(2025),
            external_ids: ExternalIds {
                tmdb: Some(2003),
                imdb: None,
                ..ExternalIds::default()
            },
            overview: None,
        }],
        detail_titles: vec![TitleMetadata {
            name: "Horizon Three".to_owned(),
            kind: DomainMediaKind::Movie,
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                tmdb: Some(2003),
                imdb: Some("tt2000003".to_owned()),
                ..ExternalIds::default()
            },
            aired_episode_count: None,
            episodes: Vec::new(),
        }],
    });
    let meta_router = Arc::new(MetadataRouter::new(
        MetadataRouterConfig::empty().with_sources_for(DomainMediaKind::Movie, vec![meta_source]),
        Arc::new(SurrealMetadataCache::new((*store).clone())),
    ));

    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![RedactedUrl::new(&base_1), RedactedUrl::new(&base_2)],
            cache_ttl_secs: 600,
            request_timeout_secs: 5,
            max_concurrency: 2,
        })
        .expect("resolver"),
    );

    let base_ctx = AppContext::from_store(Arc::clone(&store), false)
        .await
        .expect("ctx")
        .with_metadata_router(meta_router);

    let pre_search = base_ctx
        .title_find(TitleFindInput {
            query: "Horizon Three".to_owned(),
            kind: Some(rustarrr_app::schema::MediaKind::Movie),
            year: None,
            limit: Some(5),
        })
        .await
        .expect("pre-search without addons records empty IMDb hint");
    assert_eq!(pre_search.items.len(), 1);
    assert_eq!(pre_search.items[0].title_id, "tmdb:2003");
    assert_eq!(pre_search.items[0].external_ids.imdb, None);

    gate_enabled.store(false, Ordering::SeqCst);
    let ctx = base_ctx.with_stream_resolver(resolver);
    let recovered_from_empty_hint = ctx
        .stream_find(StreamFindInput {
            title_id: "tmdb:2003".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("stream.find must recover from None IMDb hint via metadata router");
    assert_eq!(recovered_from_empty_hint.streams.len(), 1);
    assert_eq!(
        recovered_from_empty_hint.streams[0].url,
        "https://cdn.example.invalid/horizon-3.mkv"
    );

    store
        .delete_metadata_cache("streams", "imdb:tt2000003")
        .await
        .expect("clear tmdb:2003 cache");
    total_requests.store(0, Ordering::SeqCst);
    peak_in_flight.store(0, Ordering::SeqCst);
    gate_enabled.store(true, Ordering::SeqCst);

    let ctx_task = ctx.clone();
    let mut search_handle = tokio::spawn(async move {
        ctx_task
            .title_find(TitleFindInput {
                query: "Horizon".to_owned(),
                kind: None,
                year: None,
                limit: Some(10),
            })
            .await
    });

    let wait_for_two_admissions = async {
        for _ in 0..2 {
            tokio::select! {
                _ = entered.notified() => {}
                finished = &mut search_handle => {
                    panic!("title.find finished prematurely before 2 concurrent admissions: {finished:?}");
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait_for_two_admissions)
        .await
        .expect("timed out waiting for 2 concurrent addon admissions");
    assert_eq!(
        in_flight.load(Ordering::SeqCst),
        2,
        "two requests must overlap simultaneously at max_concurrency=2"
    );
    assert_eq!(
        peak_in_flight.load(Ordering::SeqCst),
        2,
        "shared semaphore must cap concurrent requests across titles and addons to 2"
    );
    gate_enabled.store(false, Ordering::SeqCst);
    release.notify_waiters();

    let found = tokio::time::timeout(Duration::from_secs(10), search_handle)
        .await
        .expect("title.find hang guard")
        .expect("search task join")
        .expect("title.find");
    assert_eq!(found.items.len(), 4);
    assert_eq!(
        peak_in_flight.load(Ordering::SeqCst),
        2,
        "peak concurrency across all probes and addons must stay capped at max_concurrency=2"
    );
    assert!(
        total_requests.load(Ordering::SeqCst) >= 6,
        "all 3 uncached movies across 2 addons must execute"
    );

    let one = found
        .items
        .iter()
        .find(|i| i.title_id == "lib-monitored")
        .expect("Horizon One");
    assert!(one.in_library && one.monitored && one.streamable);

    let two = found
        .items
        .iter()
        .find(|i| i.title_id == "lib-unmonitored")
        .expect("Horizon Two");
    assert!(two.in_library && !two.monitored && !two.streamable);

    let three = found
        .items
        .iter()
        .find(|i| i.title_id == "tmdb:2003")
        .expect("Horizon Three");
    assert!(!three.in_library && !three.monitored && three.streamable);
    assert_eq!(three.external_ids.imdb.as_deref(), Some("tt2000003"));

    let series = found
        .items
        .iter()
        .find(|i| i.title_id == "lib-series")
        .expect("Horizon Series");
    assert!(series.in_library && series.monitored && series.streamable);

    fail_addons.store(true, Ordering::SeqCst);
    let cached_after_search = ctx
        .stream_find(StreamFindInput {
            title_id: "tmdb:2003".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("follow-up stream.find after title.find must hit SurrealDB cache");
    assert_eq!(cached_after_search.streams.len(), 1);
    assert_eq!(
        cached_after_search.streams[0].url,
        "https://cdn.example.invalid/horizon-3.mkv"
    );

    handle_1.abort();
    handle_2.abort();
}

#[tokio::test]
async fn malformed_addon_response_redacts_secrets_in_errors_and_health_and_recovers() {
    let return_malformed = Arc::new(AtomicBool::new(true));
    let malformed_c = Arc::clone(&return_malformed);

    let addon_router = Router::new().route(
        "/tok-SECRET_MALFORMED_TOKEN/stream/movie/{id}",
        get(move |AxumPath(_id): AxumPath<String>| {
            let malformed = Arc::clone(&malformed_c);
            async move {
                if malformed.load(Ordering::SeqCst) {
                    return (
                        StatusCode::OK,
                        Json(json!({ "streams": "SECRET_MALFORMED_TOKEN" })),
                    );
                }
                (StatusCode::OK, Json(json!({ "streams": [] })))
            }
        }),
    );

    let (base, handle) = spawn_router(addon_router).await;
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![RedactedUrl::new(format!(
                "{base}/tok-SECRET_MALFORMED_TOKEN/manifest.json?apikey=SECRET_QUERY_TOKEN"
            ))],
            cache_ttl_secs: 600,
            request_timeout_secs: 5,
            max_concurrency: 2,
        })
        .expect("resolver"),
    );

    let ctx = AppContext::from_store(store, false)
        .await
        .expect("ctx")
        .with_stream_resolver(resolver);

    let err = ctx
        .stream_find(StreamFindInput {
            title_id: "tt9999999".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect_err("malformed addon JSON must return DebridUnavailable");
    match err {
        StreamFindFailure::DebridUnavailable { message } => {
            assert!(!message.contains("SECRET_MALFORMED_TOKEN"));
            assert!(!message.contains("SECRET_QUERY_TOKEN"));
            assert!(message.contains("invalid JSON"));
        }
        other => panic!("expected DebridUnavailable, got {other:?}"),
    }

    let health = ctx.health_get().await.expect("health.get");
    assert!(!health.healthy);
    let issue = health
        .issues
        .iter()
        .find(|i| i.component.starts_with("streams:addon:"))
        .expect("degraded stream addon health issue");
    assert!(!issue.component.contains("SECRET_MALFORMED_TOKEN"));
    assert!(!issue.cause.contains("SECRET_MALFORMED_TOKEN"));
    assert!(!issue.cause.contains("SECRET_QUERY_TOKEN"));

    let missing = ctx
        .stream_find(StreamFindInput {
            title_id: "does-not-exist".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect_err("unknown id must return TitleNotFound");
    assert!(matches!(missing, StreamFindFailure::TitleNotFound { .. }));

    return_malformed.store(false, Ordering::SeqCst);
    let _ = ctx
        .stream_find(StreamFindInput {
            title_id: "tt9999999".to_owned(),
            season: None,
            episode: None,
        })
        .await
        .expect("recovered addon");
    let recovered_health = ctx.health_get().await.expect("recovered health.get");
    assert!(
        !recovered_health
            .issues
            .iter()
            .any(|i| i.component.starts_with("streams:addon:"))
    );

    handle.abort();
}

#[tokio::test]
async fn title_find_probe_timeout_preserves_stalled_addon_health_and_recovers() {
    let stall = Arc::new(AtomicBool::new(true));
    let stall_1 = Arc::clone(&stall);
    let stall_2 = Arc::clone(&stall);
    let stall_gate = Arc::new(Notify::new());
    let gate_1 = Arc::clone(&stall_gate);
    let gate_2 = Arc::clone(&stall_gate);

    let make_stalled = |stall_flag: Arc<AtomicBool>, gate: Arc<Notify>, url: &'static str| {
        Router::new().route(
            "/stream/movie/{id}",
            get(move |AxumPath(_id): AxumPath<String>| {
                let stall_flag = Arc::clone(&stall_flag);
                let gate = Arc::clone(&gate);
                async move {
                    if stall_flag.load(Ordering::SeqCst) {
                        gate.notified().await;
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "streams": [{
                                "name": "[RD+] Recovered",
                                "title": "Stall.Target.2025.1080p.WEB-DL.mkv",
                                "url": url
                            }]
                        })),
                    )
                }
            }),
        )
    };

    let (base_1, handle_1) = spawn_router(make_stalled(
        stall_1,
        gate_1,
        "https://cdn.example.invalid/recovered-1.mkv",
    ))
    .await;
    let (base_2, handle_2) = spawn_router(make_stalled(
        stall_2,
        gate_2,
        "https://cdn.example.invalid/recovered-2.mkv",
    ))
    .await;

    let store = Arc::new(Store::connect_memory().await.expect("store"));
    store
        .upsert_title(&Title {
            id: "stall-1".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Stall Alpha".to_owned(),
            sort_name: "stall alpha".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                imdb: Some("tt7000001".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("seed stall title");

    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![RedactedUrl::new(&base_1), RedactedUrl::new(&base_2)],
            cache_ttl_secs: 600,
            request_timeout_secs: 1,
            max_concurrency: 1,
        })
        .expect("resolver"),
    );

    let ctx = AppContext::from_store(store, false)
        .await
        .expect("ctx")
        .with_stream_resolver(resolver);

    let res = tokio::time::timeout(
        Duration::from_secs(10),
        ctx.title_find(TitleFindInput {
            query: "Stall".to_owned(),
            kind: Some(rustarrr_app::schema::MediaKind::Movie),
            year: None,
            limit: Some(5),
        }),
    )
    .await
    .expect("title.find must bound stalled probes")
    .expect("title.find must succeed despite stalled addons");
    assert_eq!(res.items.len(), 1);
    assert!(!res.items[0].streamable);

    let health = ctx.health_get().await.expect("health.get after stall");
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component.starts_with("streams:addon:1:")),
        "first stalled addon timeout inside unfinished single probe must be preserved in health.get: {:?}",
        health.issues
    );
    assert!(
        health.issues.iter().any(|i| i.component == "streams:probe"),
        "unfinished probe exceeding title.find budget must record streams:probe degraded: {:?}",
        health.issues
    );

    stall.store(false, Ordering::SeqCst);
    stall_gate.notify_waiters();

    let recovered = tokio::time::timeout(
        Duration::from_secs(10),
        ctx.title_find(TitleFindInput {
            query: "Stall".to_owned(),
            kind: Some(rustarrr_app::schema::MediaKind::Movie),
            year: None,
            limit: Some(5),
        }),
    )
    .await
    .expect("recovered title.find hang guard")
    .expect("recovered title.find");
    assert!(recovered.items[0].streamable);

    let recovered_health = ctx.health_get().await.expect("recovered health.get");
    assert!(
        !recovered_health
            .issues
            .iter()
            .any(|i| i.component.starts_with("streams:")),
        "recovery must clear both addon and probe health issues: {:?}",
        recovered_health.issues
    );

    handle_1.abort();
    handle_2.abort();
}

#[tokio::test]
async fn streams_config_loads_from_toml_and_env_end_to_end_via_cli() {
    let toml_cfg = RustarrrConfig::load_from_str(
        r#"
[streams]
addon_urls = [
  "https://torrentio.example.invalid/providers=yts,eztv|realdebrid=TOK_ONE/manifest.json",
  "https://comet.example.invalid/cfg/manifest.json"
]
cache_ttl_secs = 300
request_timeout_secs = 8
max_concurrency = 6
"#,
        "streams.toml",
    )
    .expect("load streams toml");
    assert_eq!(toml_cfg.streams.addon_urls.len(), 2);
    assert_eq!(toml_cfg.streams.cache_ttl_secs, 300);
    assert_eq!(toml_cfg.streams.request_timeout_secs, 8);
    assert_eq!(toml_cfg.streams.max_concurrency, 6);
    assert_eq!(
        toml_cfg.streams.addon_urls[0].as_str(),
        "https://torrentio.example.invalid/providers=yts,eztv|realdebrid=TOK_ONE/manifest.json"
    );

    let addon_1 = Router::new().route(
        "/providers=yts,eztv|realdebrid=ENV_TOK_SECRET/stream/movie/tt0133093.json",
        get(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "streams": [{
                        "name": "[RD+] EnvAddon1",
                        "title": "Matrix.1999.2160p.WEB-DL.EAC3.5.1.mkv\n💾 12 GB",
                        "url": "https://cdn-env-1.example.invalid/matrix-4k.mkv"
                    }]
                })),
            )
        }),
    );
    let addon_2 = Router::new().route(
        "/stream/movie/tt0133093.json",
        get(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "streams": [{
                        "name": "[RD+] EnvAddon2",
                        "title": "Matrix.1999.1080p.BluRay.AAC.2.0.mkv\n💾 4 GB",
                        "url": "https://cdn-env-2.example.invalid/matrix-1080p.mkv"
                    }]
                })),
            )
        }),
    );

    let (base_1, handle_1) = spawn_router(addon_1).await;
    let (base_2, handle_2) = spawn_router(addon_2).await;
    let env_urls = format!(
        "{base_1}/providers=yts,eztv|realdebrid=ENV_TOK_SECRET/manifest.json,{base_2}/manifest.json"
    );

    let bin = env!("CARGO_BIN_EXE_rustarrr");
    let output = tokio::process::Command::new(bin)
        .args(["call", "stream.find", r#"{"titleId":"tt0133093"}"#])
        .env("RUSTARRR_STREAM_ADDON_URLS", env_urls)
        .env("RUSTARRR_STREAM_CACHE_TTL_SECS", "120")
        .env("RUSTARRR_STREAM_TIMEOUT_SECS", "5")
        .env("RUSTARRR_STREAM_MAX_CONCURRENCY", "2")
        .output()
        .await
        .expect("run rustarrr stream.find with env addons");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "CLI stream.find failed: stdout={stdout} stderr={stderr}"
    );
    assert!(!stdout.contains("ENV_TOK_SECRET"));
    assert!(!stderr.contains("ENV_TOK_SECRET"));

    let parsed: Value = serde_json::from_str(&stdout).expect("parse CLI stream.find JSON");
    let streams = parsed["streams"].as_array().expect("streams array");
    assert_eq!(
        streams.len(),
        2,
        "both comma-separated env addons (including Torrentio path commas) must be queried"
    );
    assert_eq!(
        streams[0]["url"],
        "https://cdn-env-1.example.invalid/matrix-4k.mkv"
    );
    assert_eq!(
        streams[1]["url"],
        "https://cdn-env-2.example.invalid/matrix-1080p.mkv"
    );

    handle_1.abort();
    handle_2.abort();
}

#[tokio::test]
async fn title_find_probe_timeout_preserves_debrid_failure_during_subsequent_stalled_rd_call() {
    let hash_fail = "1111111111111111111111111111111111111111";
    let hash_stall = "2222222222222222222222222222222222222222";
    let stall_gate = Arc::new(Notify::new());
    let gate_c = Arc::clone(&stall_gate);

    let addon = Router::new().route(
        "/stream/movie/{id}",
        get(move |AxumPath(_id): AxumPath<String>| async move {
            (
                StatusCode::OK,
                Json(json!({
                    "streams": [
                        {
                            "name": "P2P",
                            "title": "Debrid.Cancel.2025.1080p.WEB-DL.mkv",
                            "infoHash": hash_fail
                        },
                        {
                            "name": "P2P",
                            "title": "Debrid.Cancel.2025.2160p.WEB-DL.mkv",
                            "infoHash": hash_stall
                        }
                    ]
                })),
            )
        }),
    );

    let rd_router = Router::new()
        .route(
            "/torrents/instantAvailability/{*hashes}",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": "disabled_endpoint", "error_code": 37 })),
                )
            }),
        )
        .route(
            "/torrents",
            get(move || async move {
                (
                    StatusCode::OK,
                    Json(json!([
                        {
                            "id": "rd-fail",
                            "filename": "Debrid.Cancel.1080p",
                            "hash": hash_fail,
                            "bytes": 2_000_000_000u64,
                            "status": "downloaded",
                            "progress": 100.0,
                            "files": [],
                            "links": [
                                "https://real-debrid.invalid/d/A",
                                "https://real-debrid.invalid/d/B"
                            ]
                        },
                        {
                            "id": "rd-stall",
                            "filename": "Debrid.Cancel.2160p",
                            "hash": hash_stall,
                            "bytes": 4_000_000_000u64,
                            "status": "downloaded",
                            "progress": 100.0,
                            "files": [],
                            "links": [
                                "https://real-debrid.invalid/d/C",
                                "https://real-debrid.invalid/d/D"
                            ]
                        }
                    ])),
                )
            }),
        )
        .route(
            "/torrents/info/rd-fail",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": "rd info failed" })),
                )
            }),
        )
        .route(
            "/torrents/info/rd-stall",
            get(move || {
                let gate = Arc::clone(&gate_c);
                async move {
                    gate.notified().await;
                    (StatusCode::OK, Json(json!({})))
                }
            }),
        );

    let (addon_base, addon_handle) = spawn_router(addon).await;
    let (rd_base, rd_handle) = spawn_router(rd_router).await;

    let tmp = TempDir::new().expect("tempdir");
    let store = Arc::new(Store::connect_memory().await.expect("store"));
    store
        .upsert_title(&Title {
            id: "rd-cancel-1".to_owned(),
            kind: DomainMediaKind::Movie,
            name: "Debrid Cancel".to_owned(),
            sort_name: "debrid cancel".to_owned(),
            year: Some(2025),
            aliases: Vec::new(),
            external_ids: ExternalIds {
                imdb: Some("tt8000001".to_owned()),
                ..ExternalIds::default()
            },
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("seed title");

    let rd = Arc::new(
        RealDebridClient::new(
            RealDebridConfig::new("RD_TOKEN_CANCEL_TEST", tmp.path())
                .with_base_url(&rd_base)
                .with_allow_insecure_http_for_tests(true),
        )
        .expect("rd client"),
    );
    let orch = Arc::new(
        DownloadOrchestrator::new((*store).clone(), tmp.path()).with_real_debrid(Arc::clone(&rd)),
    );
    let mut clients: HashMap<DownloadProtocol, Arc<dyn DownloadClient>> = HashMap::new();
    clients.insert(DownloadProtocol::RealDebrid, rd);

    let resolver = Arc::new(
        StreamResolver::from_config(&StreamsSectionConfig {
            addon_urls: vec![RedactedUrl::new(&addon_base)],
            cache_ttl_secs: 600,
            request_timeout_secs: 1,
            max_concurrency: 2,
        })
        .expect("resolver"),
    );

    let ctx = AppContext::from_store(store, false)
        .await
        .expect("ctx")
        .with_download_backend(orch, clients)
        .with_stream_resolver(resolver);

    let res = tokio::time::timeout(
        Duration::from_secs(10),
        ctx.title_find(TitleFindInput {
            query: "Debrid Cancel".to_owned(),
            kind: Some(rustarrr_app::schema::MediaKind::Movie),
            year: None,
            limit: Some(5),
        }),
    )
    .await
    .expect("title.find hang guard")
    .expect("title.find must return despite stalled RD call");
    assert_eq!(res.items.len(), 1);
    assert!(!res.items[0].streamable);

    let health = ctx.health_get().await.expect("health.get");
    assert!(
        health
            .issues
            .iter()
            .any(|i| i.component == "streams:debrid"),
        "completed RD failure before stalled RD call must survive probe cancellation: {:?}",
        health.issues
    );
    assert!(
        health.issues.iter().any(|i| i.component == "streams:probe"),
        "stalled RD probe must record streams:probe degraded: {:?}",
        health.issues
    );

    stall_gate.notify_waiters();
    addon_handle.abort();
    rd_handle.abort();
}
