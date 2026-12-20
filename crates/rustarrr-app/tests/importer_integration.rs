use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use acid_cat_core::{Kind, Outcome, Session};
use axum::Json;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use chrono::Utc;
use rustarrr_app::schema::MigrateImportInput;
use rustarrr_app::surfaces::TARGET_API;
use rustarrr_app::{
    AppContext, AppEndpointConfig, ImportConfig, build_app, run_dry_run_import, run_import,
};
use rustarrr_domain::{ExternalIds, MediaKind, Title};
use rustarrr_store::{HistoryEntryRecord, Store};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct MockAuth {
    expected_key: String,
    write_hits: Arc<AtomicUsize>,
}

fn verify_key(headers: &HeaderMap, expected: &str) -> Result<(), StatusCode> {
    match headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        Some(actual) if actual == expected => Ok(()),
        _ => Err(StatusCode::UNAUTHORIZED),
    }
}

async fn spawn_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.expect("serve mock");
    });
    (format!("http://{addr}"), handle)
}

fn paginate_v3(records: &[Value], params: &HashMap<String, String>) -> Value {
    let page: usize = params
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let page_size: usize = params
        .get("pageSize")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .max(1);
    let start = (page - 1) * page_size;
    let slice: Vec<Value> = records
        .iter()
        .skip(start)
        .take(page_size)
        .cloned()
        .collect();
    json!({
        "page": page,
        "pageSize": page_size,
        "totalRecords": records.len(),
        "records": slice,
    })
}

fn paginate_bazarr_no_total(rows: &[Value], params: &HashMap<String, String>) -> Value {
    let start: usize = params
        .get("start")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let length: usize = params
        .get("length")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50);
    let slice: Vec<Value> = rows.iter().skip(start).take(length).cloned().collect();
    json!({
        "data": slice,
    })
}

fn radarr_router(auth: MockAuth) -> Router {
    let history_records: Vec<Value> = (1..=5)
        .map(|id| {
            json!({
                "id": id,
                "movieId": if id % 2 == 0 { 102 } else { 101 },
                "sourceTitle": format!("Mock.Film.{id}.2024.1080p.WEB-DL-GRP"),
                "eventType": if id % 2 == 1 { "grabbed" } else { "downloadFolderImported" },
                "date": format!("2026-11-0{id}T12:00:00Z"),
                "downloadId": format!("dl-radarr-{id}"),
                "quality": { "quality": { "id": 3, "name": "WEBDL-1080p" } },
                "languages": [{ "id": 1, "name": "English" }],
                "customFormatScore": 100,
                "customFormats": [{ "id": 1, "name": "WEB Tier 01" }],
                "qualityCutoffNotMet": false
            })
        })
        .collect();

    let blocklist_records: Vec<Value> = (1..=3)
        .map(|id| {
            json!({
                "id": id,
                "movieId": 101,
                "sourceTitle": format!("Bad.Mock.Film.{id}.2024.CAM-NOPE"),
                "indexer": "MockIndexer",
                "protocol": "torrent",
                "quality": { "quality": { "id": 24, "name": "CAM" } },
                "message": "Fake release",
                "date": format!("2026-11-1{id}T10:00:00Z")
            })
        })
        .collect();

    let h_ref = Arc::new(history_records);
    let b_ref = Arc::new(blocklist_records);

    Router::new()
        .route(
            "/api/v3/movie",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 101,
                        "title": "Alpha Horizon",
                        "sortTitle": "alpha horizon",
                        "year": 2024,
                        "tmdbId": 5001,
                        "imdbId": "tt0005001",
                        "monitored": true,
                        "qualityProfileId": 1,
                        "path": "/media/movies/Alpha Horizon (2024)",
                        "rootFolderPath": "/media/movies",
                        "added": "2026-10-01T00:00:00Z",
                        "alternateTitles": [{ "title": "Horizon Alpha" }],
                        "movieFile": {
                            "id": 1001,
                            "path": "/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).mkv",
                            "size": 4500000000_i64,
                            "dateAdded": "2026-10-01T01:00:00Z"
                        }
                    },
                    {
                        "id": 102,
                        "title": "Beta Drift",
                        "sortTitle": "beta drift",
                        "year": 2025,
                        "tmdbId": 5002,
                        "imdbId": "tt0005002",
                        "monitored": false,
                        "qualityProfileId": 1,
                        "path": "/media/movies/Beta Drift (2025)",
                        "rootFolderPath": "/media/movies",
                        "added": "2026-10-02T00:00:00Z",
                        "alternateTitles": [],
                        "movieFile": null
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/qualityprofile",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 1,
                        "name": "HD-1080p",
                        "upgradeAllowed": true,
                        "cutoff": 1001,
                        "minFormatScore": 0,
                        "cutoffFormatScore": 1000,
                        "minUpgradeFormatScore": 1,
                        "items": [
                            { "quality": { "id": 4, "name": "HDTV-720p" }, "items": [], "allowed": false },
                            {
                                "id": 1001,
                                "name": "WEB 1080p",
                                "allowed": true,
                                "items": [
                                    { "quality": { "id": 3, "name": "WEBDL-1080p" }, "items": [], "allowed": true },
                                    { "quality": { "id": 15, "name": "WEBRip-1080p" }, "items": [], "allowed": true }
                                ]
                            },
                            { "quality": { "id": 7, "name": "Bluray-1080p" }, "items": [], "allowed": true }
                        ],
                        "formatItems": [
                            { "format": 1, "name": "WEB Tier 01", "score": 100 },
                            { "format": 2, "name": "Reject French Only", "score": -10000 }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/customformat",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 1,
                        "name": "WEB Tier 01",
                        "specifications": [
                            {
                                "name": "WEB-DL Source",
                                "implementation": "SourceSpecification",
                                "negate": false,
                                "required": true,
                                "fields": [{ "name": "value", "value": 7 }]
                            },
                            {
                                "name": "Good Group",
                                "implementation": "ReleaseGroupSpecification",
                                "negate": false,
                                "required": true,
                                "fields": [{ "name": "value", "value": "^(GRP|NTb)$" }]
                            }
                        ]
                    },
                    {
                        "id": 2,
                        "name": "Reject French Only",
                        "specifications": [
                            {
                                "name": "French Title",
                                "implementation": "ReleaseTitleSpecification",
                                "negate": false,
                                "required": true,
                                "fields": [{ "name": "value", "value": "\\bVOSTFR\\b" }]
                            }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/indexer",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 11,
                        "name": "Radarr Torznab A",
                        "implementation": "Torznab",
                        "protocol": "torrent",
                        "priority": 20,
                        "enableRss": true,
                        "enableAutomaticSearch": true,
                        "enableInteractiveSearch": true,
                        "supportsRss": true,
                        "supportsSearch": true,
                        "fields": [
                            { "name": "baseUrl", "value": "https://user:pw@indexer.invalid/1?apikey=leaked" },
                            { "name": "apiKey", "value": "indexer-secret-value", "privacy": "apiKey" },
                            { "name": "nestedConfig", "value": { "callbackUrl": "https://nested:secret@hook.invalid/cb?token=nestedtok", "passkey": "nested-passkey-99" } }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/history",
            get({
                let h_ref = h_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let h_ref = h_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        Ok::<_, StatusCode>(Json(paginate_v3(&h_ref, &params)))
                    }
                }
            }),
        )
        .route(
            "/api/v3/blocklist",
            get({
                let b_ref = b_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let b_ref = b_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        Ok::<_, StatusCode>(Json(paginate_v3(&b_ref, &params)))
                    }
                }
            }),
        )
        .fallback(|State(auth): State<MockAuth>| async move {
            auth.write_hits.fetch_add(1, Ordering::SeqCst);
            StatusCode::METHOD_NOT_ALLOWED
        })
        .with_state(auth)
}

fn sonarr_router(auth: MockAuth) -> Router {
    let history_records: Vec<Value> = (1..=4)
        .map(|id| {
            json!({
                "id": id,
                "seriesId": 201,
                "episodeId": 2000 + id,
                "sourceTitle": format!("[SubsPlease] Mock Anime - 0{id} (1080p) [ABC12345].mkv"),
                "eventType": "grabbed",
                "date": format!("2026-11-0{id}T14:00:00Z"),
                "downloadId": format!("dl-sonarr-{id}"),
                "quality": { "quality": { "id": 9, "name": "HDTV-1080p" } },
                "languages": [{ "id": 8, "name": "Japanese" }],
                "customFormatScore": 0,
                "customFormats": [],
                "qualityCutoffNotMet": false
            })
        })
        .collect();

    let blocklist_records: Vec<Value> = (1..=3)
        .map(|id| {
            json!({
                "id": id,
                "seriesId": 201,
                "episodeIds": [2001],
                "sourceTitle": format!("Mock.Anime.S01E0{id}.RAW.mkv"),
                "indexer": "Nyaa",
                "protocol": "torrent",
                "quality": { "quality": { "id": 9, "name": "HDTV-1080p" } },
                "message": "Japanese sub only",
                "date": format!("2026-11-1{id}T11:00:00Z")
            })
        })
        .collect();

    let h_ref = Arc::new(history_records);
    let b_ref = Arc::new(blocklist_records);

    Router::new()
        .route(
            "/api/v3/series",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 201,
                        "title": "Mock Anime",
                        "sortTitle": "mock anime",
                        "year": 2025,
                        "tvdbId": 9001,
                        "tmdbId": 9002,
                        "imdbId": "tt0009001",
                        "seriesType": "anime",
                        "monitored": true,
                        "qualityProfileId": 2,
                        "path": "/media/anime/Mock Anime",
                        "rootFolderPath": "/media/anime",
                        "added": "2026-10-05T00:00:00Z",
                        "alternateTitles": [{ "title": "Mock Anime Alias" }],
                        "seasons": [
                            { "seasonNumber": 1, "monitored": true }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/episode",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 2001,
                        "seriesId": 201,
                        "seasonNumber": 1,
                        "episodeNumber": 1,
                        "absoluteEpisodeNumber": 1,
                        "title": "Ep 1",
                        "airDate": "2026-10-01",
                        "monitored": true,
                        "episodeFileId": 3001
                    },
                    {
                        "id": 2002,
                        "seriesId": 201,
                        "seasonNumber": 1,
                        "episodeNumber": 2,
                        "absoluteEpisodeNumber": 2,
                        "title": "Ep 2",
                        "airDate": "2026-10-08",
                        "monitored": true,
                        "episodeFileId": 3001
                    },
                    {
                        "id": 2003,
                        "seriesId": 201,
                        "seasonNumber": 1,
                        "episodeNumber": 3,
                        "absoluteEpisodeNumber": 3,
                        "title": "Ep 3",
                        "airDate": "2026-10-15",
                        "monitored": true,
                        "episodeFileId": 3002
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/episodefile",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 3001,
                        "seriesId": 201,
                        "seasonNumber": 1,
                        "path": "/media/anime/Mock Anime/Season 01/Mock Anime - S01E01-E02.mkv",
                        "size": 2100000000_i64,
                        "dateAdded": "2026-10-09T00:00:00Z"
                    },
                    {
                        "id": 3002,
                        "seriesId": 201,
                        "seasonNumber": 1,
                        "path": "/media/anime/Mock Anime/Season 01/Mock Anime - S01E03.mkv",
                        "size": 1100000000_i64,
                        "dateAdded": "2026-10-16T00:00:00Z"
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/qualityprofile",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 2,
                        "name": "Anime 1080p",
                        "upgradeAllowed": true,
                        "cutoff": 7,
                        "minFormatScore": 0,
                        "cutoffFormatScore": 500,
                        "minUpgradeFormatScore": 1,
                        "items": [
                            { "quality": { "id": 9, "name": "HDTV-1080p" }, "items": [], "allowed": true },
                            { "quality": { "id": 3, "name": "WEBDL-1080p" }, "items": [], "allowed": true },
                            { "quality": { "id": 7, "name": "Bluray-1080p" }, "items": [], "allowed": true }
                        ],
                        "formatItems": [
                            { "format": 10, "name": "Japanese Sub Only", "score": -10000 }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/customformat",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 10,
                        "name": "Japanese Sub Only",
                        "specifications": [
                            {
                                "name": "RAW or JPSub",
                                "implementation": "ReleaseTitleSpecification",
                                "negate": false,
                                "required": true,
                                "fields": [{ "name": "value", "value": "\\b(RAW|JPSub)\\b" }]
                            }
                        ]
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/indexer",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 21,
                        "name": "Sonarr Nyaa",
                        "implementation": "Torznab",
                        "protocol": "torrent",
                        "priority": 15,
                        "enableRss": true,
                        "enableAutomaticSearch": true,
                        "enableInteractiveSearch": true,
                        "supportsRss": true,
                        "supportsSearch": true,
                        "fields": []
                    }
                ])))
            }),
        )
        .route(
            "/api/v3/history",
            get({
                let h_ref = h_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let h_ref = h_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        Ok::<_, StatusCode>(Json(paginate_v3(&h_ref, &params)))
                    }
                }
            }),
        )
        .route(
            "/api/v3/blocklist",
            get({
                let b_ref = b_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let b_ref = b_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        Ok::<_, StatusCode>(Json(paginate_v3(&b_ref, &params)))
                    }
                }
            }),
        )
        .fallback(|State(auth): State<MockAuth>| async move {
            auth.write_hits.fetch_add(1, Ordering::SeqCst);
            StatusCode::METHOD_NOT_ALLOWED
        })
        .with_state(auth)
}

fn prowlarr_router(auth: MockAuth) -> Router {
    Router::new()
        .route(
            "/api/v1/indexer",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!([
                    {
                        "id": 31,
                        "name": "Nyaa.si",
                        "definitionName": "nyaasi",
                        "implementation": "Cardigann",
                        "protocol": "torrent",
                        "priority": 25,
                        "enable": true,
                        "indexerUrls": ["https://u:pw@nyaa.invalid/?passkey=prowlarrpasskey"],
                        "supportsRss": true,
                        "supportsSearch": true,
                        "fields": [
                            { "name": "password", "value": "prowlarr-secret-pass", "privacy": "password" }
                        ]
                    },
                    {
                        "id": 32,
                        "name": "Knaben",
                        "definitionName": "knaben",
                        "implementation": "Knaben",
                        "protocol": "torrent",
                        "priority": 25,
                        "enable": true,
                        "indexerUrls": ["https://knaben.org/"],
                        "supportsRss": true,
                        "supportsSearch": true,
                        "fields": []
                    }
                ])))
            }),
        )
        .with_state(auth)
}

fn bazarr_router(auth: MockAuth) -> Router {
    let movie_history: Vec<Value> = (1..=3)
        .map(|i| {
            json!({
                "radarrId": 101,
                "action": 1,
                "provider": "opensubtitlescom",
                "score": "98.0%",
                "subs_id": format!("m-sub-{i}"),
                "subtitles_path": format!("/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).en.{i}.srt"),
                "description": format!("Downloaded movie sub {i}"),
                "timestamp": "1 day ago",
                "parsed_timestamp": format!("11/0{i}/26 10:00:00"),
                "language": { "code2": "en", "code3": "eng", "hi": false, "forced": false }
            })
        })
        .collect();

    let ep_history: Vec<Value> = (1..=5)
        .map(|i| {
            json!({
                "sonarrSeriesId": 201,
                "sonarrEpisodeId": 2003,
                "action": 1,
                "provider": "subdl",
                "score": "95.0%",
                "subs_id": format!("e-sub-{i}"),
                "subtitles_path": format!("/media/anime/Mock Anime/Season 01/Mock Anime - S01E03.th.{i}.srt"),
                "description": format!("Downloaded episode sub {i}"),
                "timestamp": "2 days ago",
                "parsed_timestamp": format!("11/0{i}/26 12:30:00"),
                "language": { "code2": "th", "code3": "tha", "hi": false, "forced": false }
            })
        })
        .collect();

    let mh_ref = Arc::new(movie_history);
    let eh_ref = Arc::new(ep_history);

    Router::new()
        .route(
            "/api/system/status",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!({ "data": { "bazarr_version": "1.5.1" } })))
            }),
        )
        .route(
            "/api/movies",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!({
                    "total": 1,
                    "data": [
                        {
                            "radarrId": 101,
                            "path": "/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).mkv",
                            "subtitles": [
                                { "code2": "en", "code3": "eng", "name": "English", "path": null, "hi": false, "forced": false },
                                { "code2": "en", "code3": "eng", "name": "English", "path": "/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).en.srt", "hi": false, "forced": false },
                                { "code2": "en", "code3": "eng", "name": "English HI", "path": "/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).en.hi.srt", "hi": true, "forced": false },
                                { "code2": "th", "code3": "tha", "name": "Thai", "path": "/media/movies/Alpha Horizon (2024)/Alpha Horizon (2024).th.srt", "hi": false, "forced": false }
                            ]
                        }
                    ]
                })))
            }),
        )
        .route(
            "/api/series",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!({
                    "total": 1,
                    "data": [{ "sonarrSeriesId": 201 }]
                })))
            }),
        )
        .route(
            "/api/episodes",
            get(|State(auth): State<MockAuth>, headers: HeaderMap| async move {
                verify_key(&headers, &auth.expected_key)?;
                Ok::<_, StatusCode>(Json(json!({
                    "total": 1,
                    "data": [
                        {
                            "sonarrSeriesId": 201,
                            "sonarrEpisodeId": 2003,
                            "path": "/media/anime/Mock Anime/Season 01/Mock Anime - S01E03.mkv",
                            "subtitles": [
                                { "code2": "en", "code3": "eng", "name": "English", "path": "/media/anime/Mock Anime/Season 01/Mock Anime - S01E03.en.srt", "hi": false, "forced": false },
                                { "code2": "th", "code3": "tha", "name": "Thai", "path": "/media/anime/Mock Anime/Season 01/Mock Anime - S01E03.th.srt", "hi": false, "forced": false }
                            ]
                        }
                    ]
                })))
            }),
        )
        .route(
            "/api/movies/history",
            get({
                let mh_ref = mh_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let mh_ref = mh_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        let start: usize = params
                            .get("start")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        let length: usize = params
                            .get("length")
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(50);
                        let slice: Vec<Value> =
                            mh_ref.iter().skip(start).take(length).cloned().collect();
                        Ok::<_, StatusCode>(Json(json!({
                            "total": mh_ref.len(),
                            "data": slice,
                        })))
                    }
                }
            }),
        )
        .route(
            "/api/episodes/history",
            get({
                let eh_ref = eh_ref.clone();
                move |State(auth): State<MockAuth>,
                      headers: HeaderMap,
                      Query(params): Query<HashMap<String, String>>| {
                    let eh_ref = eh_ref.clone();
                    async move {
                        verify_key(&headers, &auth.expected_key)?;
                        Ok::<_, StatusCode>(Json(paginate_bazarr_no_total(&eh_ref, &params)))
                    }
                }
            }),
        )
        .with_state(auth)
}

#[tokio::test]
async fn importer_verifies_zero_loss_dry_run_idempotency_and_secret_redaction() {
    let write_hits = Arc::new(AtomicUsize::new(0));
    let (radarr_url, h1) = spawn_router(radarr_router(MockAuth {
        expected_key: "radarr-test-key".to_owned(),
        write_hits: write_hits.clone(),
    }))
    .await;
    let (sonarr_url, h2) = spawn_router(sonarr_router(MockAuth {
        expected_key: "sonarr-test-key".to_owned(),
        write_hits: write_hits.clone(),
    }))
    .await;
    let (prowlarr_url, h3) = spawn_router(prowlarr_router(MockAuth {
        expected_key: "prowlarr-test-key".to_owned(),
        write_hits: write_hits.clone(),
    }))
    .await;
    let (bazarr_url, h4) = spawn_router(bazarr_router(MockAuth {
        expected_key: "bazarr-test-key".to_owned(),
        write_hits: write_hits.clone(),
    }))
    .await;

    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("surrealkv");
    let store = Store::connect_surrealkv(&db_path)
        .await
        .expect("open surrealkv");

    let base_config = ImportConfig {
        radarr: Some(AppEndpointConfig::new(&radarr_url, "radarr-test-key")),
        sonarr: Some(AppEndpointConfig::new(&sonarr_url, "sonarr-test-key")),
        prowlarr: Some(AppEndpointConfig::new(&prowlarr_url, "prowlarr-test-key")),
        bazarr: Some(AppEndpointConfig::new(&bazarr_url, "bazarr-test-key")),
        dry_run: true,
        page_size: 2,
        timeout_secs: 10,
    };

    let dry_report = run_import(&store, &base_config)
        .await
        .expect("dry-run import");
    assert!(dry_report.dry_run);
    assert!(
        dry_report.zero_loss,
        "discrepancies: {:?}",
        dry_report.discrepancies
    );
    assert_eq!(dry_report.movies.persisted, 2);
    assert_eq!(dry_report.series.persisted, 1);
    assert_eq!(dry_report.seasons.persisted, 1);
    assert_eq!(dry_report.episodes.persisted, 3);
    assert_eq!(dry_report.media_files.persisted, 3);
    assert_eq!(dry_report.subtitles.persisted, 5);
    assert_eq!(dry_report.indexers.persisted, 4);
    assert_eq!(dry_report.profiles.persisted, 2);
    assert_eq!(dry_report.custom_formats.persisted, 3);
    assert_eq!(dry_report.rule_packs.persisted, 2);
    assert_eq!(dry_report.history_entries.persisted, 17);
    assert_eq!(dry_report.blocklist_entries.persisted, 6);
    assert_eq!(dry_report.compiled_packs.len(), 2);
    assert!(dry_report.compiled_packs.iter().all(|p| p.compiled_ok));

    assert_eq!(
        store.count_titles(None).await.expect("count titles"),
        0,
        "dry-run must not mutate production store"
    );
    assert_eq!(
        store.count_history_entries(None).await.expect("count hist"),
        0
    );

    store
        .upsert_title(&Title {
            id: "manual:preexisting:1".to_owned(),
            kind: MediaKind::Movie,
            name: "Preexisting Unrelated Film".to_owned(),
            sort_name: "preexisting unrelated film".to_owned(),
            year: Some(2020),
            aliases: Vec::new(),
            external_ids: ExternalIds::default(),
            monitored: true,
            profile_id: None,
            root_path: None,
            aired_episode_count: None,
            added_at: Utc::now(),
        })
        .await
        .expect("seed preexisting unrelated title");
    store
        .upsert_history_entry(&HistoryEntryRecord {
            id: "manual:history:1".to_owned(),
            source_app: "manual".to_owned(),
            source_id: "1".to_owned(),
            event_type: "manual".to_owned(),
            title_id: None,
            episode_id: None,
            source_title: Some("Preexisting".to_owned()),
            quality: None,
            languages: Vec::new(),
            custom_format_score: None,
            download_id: None,
            occurred_at: Utc::now(),
            payload: json!({}),
        })
        .await
        .expect("seed preexisting unrelated history");

    let mut live_config = base_config.clone();
    live_config.dry_run = false;
    let first_report = run_import(&store, &live_config)
        .await
        .expect("first real import");
    assert!(!first_report.dry_run);
    assert!(
        first_report.zero_loss,
        "exact per-source ID verification must ignore unrelated preexisting rows: {:?}",
        first_report.discrepancies
    );
    assert_eq!(first_report.movies.persisted, 2);
    assert_eq!(first_report.history_entries.persisted, 17);
    assert_eq!(
        store
            .count_titles(Some(MediaKind::Movie))
            .await
            .expect("movies"),
        3
    );
    assert_eq!(
        store
            .count_titles(Some(MediaKind::Anime))
            .await
            .expect("anime"),
        1
    );
    assert_eq!(store.count_episodes().await.expect("eps"), 3);
    assert_eq!(store.count_media_files().await.expect("files"), 3);
    assert_eq!(store.count_subtitles().await.expect("subs"), 5);
    assert_eq!(store.count_indexers().await.expect("indexers"), 4);
    assert_eq!(store.count_profiles(None).await.expect("profiles"), 2);
    assert_eq!(store.count_rule_packs().await.expect("packs"), 2);
    assert_eq!(
        store.count_history_entries(None).await.expect("history"),
        18
    );
    assert_eq!(
        store
            .count_blocklist_entries(None)
            .await
            .expect("blocklist"),
        6
    );

    let stored_indexers = store.list_indexers().await.expect("list indexers");
    let serialized_indexers = serde_json::to_string(&stored_indexers).expect("serialize");
    assert!(!serialized_indexers.contains("indexer-secret-value"));
    assert!(!serialized_indexers.contains("prowlarr-secret-pass"));
    assert!(!serialized_indexers.contains("prowlarrpasskey"));
    assert!(!serialized_indexers.contains("nested-passkey-99"));
    assert!(!serialized_indexers.contains("nestedtok"));
    assert!(!serialized_indexers.contains("user:pw@"));
    assert!(!serialized_indexers.contains("u:pw@"));
    assert!(!serialized_indexers.contains("apikey=leaked"));

    store.shutdown().await.expect("shutdown store");

    let reopened = Arc::new(
        Store::connect_surrealkv(&db_path)
            .await
            .expect("reopen surrealkv"),
    );
    let second_report = run_import(&reopened, &live_config)
        .await
        .expect("idempotent re-import");
    assert!(
        second_report.zero_loss,
        "re-import must be idempotent without double-counting: {:?}",
        second_report.discrepancies
    );
    assert_eq!(reopened.count_titles(None).await.expect("titles"), 4);
    assert_eq!(
        reopened.count_history_entries(None).await.expect("history"),
        18
    );
    assert_eq!(
        reopened
            .count_blocklist_entries(None)
            .await
            .expect("blocklist"),
        6
    );
    assert_eq!(reopened.count_subtitles().await.expect("subs"), 5);

    let app = build_app().expect("build app");
    let ctx = Arc::new(
        AppContext::from_store(reopened.clone(), true)
            .await
            .expect("app context")
            .with_import_sources(base_config.clone()),
    );
    let session = Session::open(&app, TARGET_API, ctx);
    let cancel = CancellationToken::new();
    let outcome = session
        .invoke(
            "migrate.import",
            json!({ "dryRun": true, "pageSize": 2, "radarrUrl": format!("{radarr_url}/") }),
            &cancel,
        )
        .await;
    match outcome {
        Outcome::Value(val) => {
            assert_eq!(val["dryRun"], json!(true));
            assert_eq!(val["zeroLoss"], json!(true));
            assert_eq!(val["historyEntries"]["persisted"], json!(17));
            assert_eq!(val["subtitles"]["persisted"], json!(5));
        }
        other => panic!("expected Outcome::Value from migrate.import, got {other:?}"),
    }

    let attacker_hits = Arc::new(AtomicUsize::new(0));
    let (attacker_url, h_attacker) = spawn_router(Router::new().fallback({
        let hits = attacker_hits.clone();
        move || {
            let hits = hits.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }
    }))
    .await;

    let untrusted_override = session
        .invoke(
            "migrate.import",
            json!({ "dryRun": true, "radarrUrl": attacker_url }),
            &cancel,
        )
        .await;
    assert!(
        matches!(untrusted_override, Outcome::CallFailure(ref cf) if cf.kind == Kind::InvalidInput),
        "untrusted origin override must fail with InvalidInput, got {untrusted_override:?}"
    );
    assert_eq!(
        attacker_hits.load(Ordering::SeqCst),
        0,
        "configured API key must never be sent to untrusted caller-supplied URL"
    );

    let unconfigured_ctx = Arc::new(
        AppContext::from_store(reopened.clone(), true)
            .await
            .expect("unconfigured ctx"),
    );
    let unconfigured_session = Session::open(&app, TARGET_API, unconfigured_ctx);
    let unconfigured_override = unconfigured_session
        .invoke(
            "migrate.import",
            json!({ "dryRun": true, "radarrUrl": attacker_url }),
            &cancel,
        )
        .await;
    assert!(
        matches!(unconfigured_override, Outcome::CallFailure(ref cf) if cf.kind == Kind::InvalidInput),
        "caller-supplied URL without trusted endpoint must fail with InvalidInput, got {unconfigured_override:?}"
    );
    assert_eq!(attacker_hits.load(Ordering::SeqCst), 0);
    unconfigured_session.close();

    let ephemeral_store = Arc::new(Store::connect_memory().await.expect("ephemeral mem store"));
    let ephemeral_ctx = Arc::new(
        AppContext::from_store(ephemeral_store, false)
            .await
            .expect("ephemeral ctx")
            .with_import_sources(base_config.clone()),
    );
    let ephemeral_session = Session::open(&app, TARGET_API, ephemeral_ctx);
    let ephemeral_write = ephemeral_session
        .invoke("migrate.import", json!({ "dryRun": false }), &cancel)
        .await;
    assert!(
        matches!(ephemeral_write, Outcome::CallFailure(ref cf) if cf.kind == Kind::InvalidInput),
        "non-dry-run import on ephemeral store must fail with InvalidInput, got {ephemeral_write:?}"
    );
    let ephemeral_dry = ephemeral_session
        .invoke("migrate.import", json!({ "dryRun": true }), &cancel)
        .await;
    assert!(
        matches!(ephemeral_dry, Outcome::Value(ref v) if v["zeroLoss"] == json!(true)),
        "dry-run import on ephemeral store must still succeed, got {ephemeral_dry:?}"
    );
    ephemeral_session.close();
    session.close();

    let mem_url_cli = Command::new(env!("CARGO_BIN_EXE_rustarrr"))
        .args(["migrate", "import", "--dryRun", "false"])
        .env("RUSTARRR_DB_URL", "mem://")
        .env_remove("RUSTARRR_DB_PATH")
        .env("RADARR_URL", &radarr_url)
        .env("RADARR_API_KEY", "radarr-secret-key")
        .output()
        .expect("run rustarrr CLI with RUSTARRR_DB_URL=mem://");
    assert!(
        !mem_url_cli.status.success(),
        "RUSTARRR_DB_URL=mem:// must be rejected for non-dry-run import; stdout={}, stderr={}",
        String::from_utf8_lossy(&mem_url_cli.stdout),
        String::from_utf8_lossy(&mem_url_cli.stderr),
    );
    let mem_url_stderr = String::from_utf8_lossy(&mem_url_cli.stderr);
    assert!(
        mem_url_stderr.contains("ws://") && mem_url_stderr.contains("wss://"),
        "expected scheme error for RUSTARRR_DB_URL=mem://, got: {mem_url_stderr}"
    );

    let (redirect_url, h_redir) = spawn_router(Router::new().fallback({
        let target = format!("{attacker_url}/steal");
        move || {
            let target = target.clone();
            async move { (StatusCode::FOUND, [(header::LOCATION, target)]).into_response() }
        }
    }))
    .await;
    let redirect_err = run_dry_run_import(&ImportConfig {
        radarr: Some(AppEndpointConfig::new(&redirect_url, "do-not-exfiltrate")),
        dry_run: true,
        ..ImportConfig::default()
    })
    .await
    .expect_err("302 redirect must be rejected without following");
    assert!(
        redirect_err.to_string().contains("HTTP 302"),
        "expected HTTP 302 error, got: {redirect_err}"
    );
    assert_eq!(
        attacker_hits.load(Ordering::SeqCst),
        0,
        "cross-origin redirect must never forward X-Api-Key"
    );

    let input_debug = format!(
        "{:?}",
        MigrateImportInput {
            radarr_url: Some(
                "https://alice:pw123@radarr.invalid/api?apikey=inputsecret".to_owned()
            ),
            sonarr_url: None,
            prowlarr_url: None,
            bazarr_url: None,
            dry_run: Some(true),
            page_size: None,
        }
    );
    assert!(!input_debug.contains("pw123"));
    assert!(!input_debug.contains("inputsecret"));
    assert!(!input_debug.contains("alice"));

    assert_eq!(write_hits.load(Ordering::SeqCst), 0);

    let secret_endpoint = AppEndpointConfig::new(
        "https://alice:supersecretpw@example.invalid:7878/radarr?apikey=querysecret123",
        "header-secret-xyz",
    );
    let debug_text = format!("{secret_endpoint:?}");
    assert!(!debug_text.contains("supersecretpw"));
    assert!(!debug_text.contains("querysecret123"));
    assert!(!debug_text.contains("header-secret-xyz"));
    assert!(debug_text.contains("[REDACTED]"));

    let (err_url, h_err) = spawn_router(Router::new().fallback(|| async {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "boom header-secret-xyz https://alice:supersecretpw@example.invalid/x?apikey=querysecret123",
        )
            .into_response()
    }))
    .await;
    let failing_cfg = ImportConfig {
        radarr: Some(AppEndpointConfig::new(
            format!("{err_url}/?apikey=querysecret123"),
            "header-secret-xyz",
        )),
        dry_run: true,
        ..ImportConfig::default()
    };
    let err = run_import(&reopened, &failing_cfg)
        .await
        .expect_err("expected HTTP 500 error");
    let err_msg = err.to_string();
    assert!(
        !err_msg.contains("header-secret-xyz"),
        "leaked api key: {err_msg}"
    );
    assert!(
        !err_msg.contains("querysecret123"),
        "leaked query secret: {err_msg}"
    );
    assert!(
        !err_msg.contains("supersecretpw"),
        "leaked url password: {err_msg}"
    );

    for handle in [h1, h2, h3, h4, h_attacker, h_redir, h_err] {
        handle.abort();
    }
}
