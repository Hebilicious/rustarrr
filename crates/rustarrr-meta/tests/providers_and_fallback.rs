use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use rustarrr_domain::{ExtensionError, ExternalIds, MediaKind, MetadataQuery, MetadataSource};
use rustarrr_meta::{
    AniDbConfig, AniDbProvider, AniListConfig, AniListProvider, InMemoryMetadataCache, MalConfig,
    MalProvider, MetadataRouter, MetadataRouterConfig, RadarrProxyConfig, RadarrProxyProvider,
    SkyHookConfig, SkyHookProvider, TmdbConfig, TmdbProvider, TvdbConfig, TvdbProvider, redact_url,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[derive(Default)]
struct MockState {
    skyhook_fail: bool,
    radarr_fail: bool,
    tvdb_login_calls: AtomicUsize,
    tvdb_reject_first_token: bool,
    tmdb_calls: AtomicUsize,
}

async fn spawn_mock_providers(state: Arc<MockState>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route("/skyhook/v1/tvdb/search/en/", get(skyhook_search))
        .route("/skyhook/v1/tvdb/shows/en/{id}", get(skyhook_show))
        .route("/radarr/v1/search", get(radarr_search))
        .route("/radarr/v1/movie/{id}", get(radarr_movie))
        .route("/radarr/v1/movie/imdb/{imdb}", get(radarr_movie_imdb))
        .route("/tmdb/search/movie", get(tmdb_search_movie))
        .route("/tmdb/movie/{id}", get(tmdb_movie))
        .route("/tmdb/tv/{id}", get(tmdb_tv))
        .route("/tmdb/tv/{id}/season/{season}", get(tmdb_tv_season))
        .route("/tvdb/login", post(tvdb_login))
        .route("/tvdb/search", get(tvdb_search))
        .route("/tvdb/series/{id}/extended", get(tvdb_series))
        .route("/tvdb/series/{id}/episodes/default", get(tvdb_episodes))
        .route("/anilist", post(anilist_graphql))
        .route("/mal/anime", get(mal_search))
        .route("/mal/anime/{id}", get(mal_detail))
        .route("/anidb/httpapi", get(anidb_xml))
        .with_state(state);

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    format!("http://{addr}")
}

async fn skyhook_search(
    State(state): State<Arc<MockState>>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if state.skyhook_fail {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "down"})),
        );
    }
    let term = params.get("term").map(String::as_str).unwrap_or("");
    if term.eq_ignore_ascii_case("Frieren") {
        return (
            StatusCode::OK,
            Json(json!([
                {
                    "title": "Frieren: Beyond Journey's End",
                    "tvdbId": 424536,
                    "tmdbId": 209867,
                    "imdbId": "tt22248376",
                    "anidbIds": [17617],
                    "aniListIds": [154587],
                    "malIds": [52991],
                    "firstAired": "2023-09-29",
                    "overview": "After a ten-year quest to defeat the Demon King.",
                    "genres": ["Adventure", "Anime", "Drama", "Fantasy"]
                }
            ])),
        );
    }
    (
        StatusCode::OK,
        Json(json!([
            {
                "title": "Severance",
                "tvdbId": 371980,
                "tmdbId": 95396,
                "imdbId": "tt11280740",
                "anidbIds": [],
                "aniListIds": [],
                "malIds": [],
                "firstAired": "2022-02-18",
                "overview": "Mark leads a team of office workers.",
                "genres": ["Drama", "Science Fiction"]
            }
        ])),
    )
}

async fn skyhook_show(
    State(state): State<Arc<MockState>>,
    Path(id): Path<u64>,
) -> impl IntoResponse {
    if state.skyhook_fail {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "down"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "title": "Severance",
            "tvdbId": id,
            "tmdbId": 95396,
            "imdbId": "tt11280740",
            "firstAired": "2022-02-18",
            "alternativeTitles": [{"title": "Severance (2022)"}],
            "episodes": [
                {
                    "seasonNumber": 1,
                    "episodeNumber": 1,
                    "title": "Good News About Hell",
                    "airDate": "2022-02-18"
                },
                {
                    "seasonNumber": 1,
                    "episodeNumber": 2,
                    "title": "Half Loop",
                    "airDate": "2022-02-18"
                }
            ]
        })),
    )
}

async fn radarr_search(State(state): State<Arc<MockState>>) -> impl IntoResponse {
    if state.radarr_fail {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": "bad gateway"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!([
            {
                "Title": "Inception",
                "Year": 2010,
                "TmdbId": 27205,
                "ImdbId": "tt1375666",
                "Overview": "A thief who steals corporate secrets."
            }
        ])),
    )
}

async fn radarr_movie(
    State(state): State<Arc<MockState>>,
    Path(id): Path<u64>,
) -> impl IntoResponse {
    if state.radarr_fail {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "down"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "Title": "Inception",
            "Year": 2010,
            "TmdbId": id,
            "ImdbId": "tt1375666",
            "OriginalTitle": "Inception",
            "AlternativeTitles": [{"Title": "El Origen"}]
        })),
    )
}

async fn radarr_movie_imdb(
    State(state): State<Arc<MockState>>,
    Path(imdb): Path<String>,
) -> impl IntoResponse {
    if state.radarr_fail {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "down"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "title": "Inception",
            "year": 2010,
            "tmdbId": 27205,
            "imdbId": imdb
        })),
    )
}

async fn tmdb_search_movie(
    State(state): State<Arc<MockState>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    state.tmdb_calls.fetch_add(1, Ordering::SeqCst);
    let authed = params.get("api_key").map(String::as_str) == Some("tmdb-secret-key")
        || headers.get("authorization").and_then(|v| v.to_str().ok())
            == Some("Bearer tmdb-bearer-token");
    if !authed {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"status_message": "Invalid API key"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "results": [
                {
                    "id": 27205,
                    "title": "Inception",
                    "release_date": "2010-07-16",
                    "overview": "Cobb, a skilled thief."
                }
            ]
        })),
    )
}

async fn tmdb_movie(
    State(state): State<Arc<MockState>>,
    Path(id): Path<u64>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    state.tmdb_calls.fetch_add(1, Ordering::SeqCst);
    let authed = params.get("api_key").map(String::as_str) == Some("tmdb-secret-key")
        || headers.get("authorization").and_then(|v| v.to_str().ok())
            == Some("Bearer tmdb-bearer-token");
    if !authed {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": id,
            "title": "Inception",
            "original_title": "Inception",
            "release_date": "2010-07-16",
            "imdb_id": "tt1375666",
            "external_ids": {"imdb_id": "tt1375666"},
            "alternative_titles": {"titles": [{"title": "Origin"}]}
        })),
    )
}

async fn tmdb_tv(
    Path(id): Path<u64>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if params.get("api_key").map(String::as_str) != Some("tmdb-secret-key") {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": id,
            "name": "Severance",
            "first_air_date": "2022-02-18",
            "external_ids": {"imdb_id": "tt11280740", "tvdb_id": 371980},
            "seasons": [{"season_number": 1}]
        })),
    )
}

async fn tmdb_tv_season(Path((_id, season)): Path<(u64, u32)>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({
            "episodes": [
                {
                    "season_number": season,
                    "episode_number": 1,
                    "name": "Good News About Hell",
                    "air_date": "2022-02-18"
                }
            ]
        })),
    )
}

async fn tvdb_login(
    State(state): State<Arc<MockState>>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if body.get("apikey").and_then(Value::as_str) != Some("tvdb-secret-key") {
        return (StatusCode::UNAUTHORIZED, Json(json!({"status": "failure"})));
    }
    let n = state.tvdb_login_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let token = if state.tvdb_reject_first_token && n == 1 {
        "expired-jwt-token"
    } else {
        "valid-jwt-token"
    };
    (StatusCode::OK, Json(json!({"data": {"token": token}})))
}

async fn tvdb_search(headers: HeaderMap) -> impl IntoResponse {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer valid-jwt-token")
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"status": "unauthorized"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": [
                {
                    "tvdb_id": "371980",
                    "name": "Severance",
                    "year": "2022",
                    "type": "series",
                    "overview": "Office workers with severed memories.",
                    "remote_ids": [
                        {"id": "tt11280740", "sourceName": "IMDB"},
                        {"id": "95396", "sourceName": "TheMovieDB.com"}
                    ]
                }
            ]
        })),
    )
}

async fn tvdb_series(Path(id): Path<u64>, headers: HeaderMap) -> impl IntoResponse {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer valid-jwt-token")
    {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": {
                "id": id,
                "name": "Severance",
                "firstAired": "2022-02-18",
                "aliases": [{"name": "Severance TV"}],
                "remoteIds": [{"id": "tt11280740", "sourceName": "IMDB"}]
            }
        })),
    )
}

async fn tvdb_episodes(headers: HeaderMap) -> impl IntoResponse {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer valid-jwt-token")
    {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": {
                "episodes": [
                    {
                        "seasonNumber": 1,
                        "number": 1,
                        "absoluteNumber": 1,
                        "name": "Good News About Hell",
                        "aired": "2022-02-18"
                    }
                ]
            },
            "links": {"next": null}
        })),
    )
}

async fn anilist_graphql(Json(body): Json<Value>) -> impl IntoResponse {
    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
    if query.contains("Page(") {
        return (
            StatusCode::OK,
            Json(json!({
                "data": {
                    "Page": {
                        "media": [
                            {
                                "id": 154587,
                                "idMal": 52991,
                                "title": {
                                    "romaji": "Sousou no Frieren",
                                    "english": "Frieren: Beyond Journey's End",
                                    "native": "葬送のフリーレン"
                                },
                                "synonyms": ["Frieren at the Funeral"],
                                "startDate": {"year": 2023},
                                "description": "Elven mage Frieren."
                            }
                        ]
                    }
                }
            })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": {
                "Media": {
                    "id": 154587,
                    "idMal": 52991,
                    "title": {
                        "romaji": "Sousou no Frieren",
                        "english": "Frieren: Beyond Journey's End",
                        "native": "葬送のフリーレン"
                    },
                    "synonyms": ["Frieren at the Funeral"],
                    "startDate": {"year": 2023},
                    "status": "FINISHED",
                    "episodes": 28,
                    "nextAiringEpisode": null,
                    "airingSchedule": {
                        "nodes": [
                            {"episode": 1, "airingAt": 1695996000},
                            {"episode": 2, "airingAt": 1695999600}
                        ]
                    }
                }
            }
        })),
    )
}

async fn mal_search(headers: HeaderMap) -> impl IntoResponse {
    if headers.get("x-mal-client-id").and_then(|v| v.to_str().ok()) != Some("mal-secret-client") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_client"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "data": [
                {
                    "node": {
                        "id": 52991,
                        "title": "Sousou no Frieren",
                        "start_date": "2023-09-29",
                        "num_episodes": 28,
                        "status": "finished_airing",
                        "synopsis": "After a decade-long quest."
                    }
                }
            ]
        })),
    )
}

async fn mal_detail(Path(id): Path<u64>, headers: HeaderMap) -> impl IntoResponse {
    if headers.get("x-mal-client-id").and_then(|v| v.to_str().ok()) != Some("mal-secret-client") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_client"})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "id": id,
            "title": "Sousou no Frieren",
            "alternative_titles": {
                "en": "Frieren: Beyond Journey's End",
                "ja": "葬送のフリーレン",
                "synonyms": ["Frieren at the Funeral"]
            },
            "start_date": "2023-09-29",
            "num_episodes": 28,
            "status": "finished_airing"
        })),
    )
}

async fn anidb_xml(Query(params): Query<HashMap<String, String>>) -> impl IntoResponse {
    if params.get("client").map(String::as_str) != Some("anidb-secret-client") {
        return (
            StatusCode::OK,
            r#"<?xml version="1.0" encoding="UTF-8"?><error code="302">CLIENT VERSION MISSING OR INVALID</error>"#,
        );
    }
    (
        StatusCode::OK,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<anime id="17617">
  <startdate>2023-09-29</startdate>
  <titles>
    <title xml:lang="x-jat" type="main">Sousou no Frieren</title>
    <title xml:lang="en" type="official">Frieren: Beyond Journey's End</title>
  </titles>
  <episodes>
    <episode id="1">
      <epno type="1">1</epno>
      <airdate>2023-09-29</airdate>
      <title xml:lang="en">The Journey's End</title>
    </episode>
    <episode id="2">
      <epno type="2">S1</epno>
      <airdate>2023-10-11</airdate>
      <title xml:lang="en">Mini Anime 1</title>
    </episode>
  </episodes>
</anime>"#,
    )
}

#[tokio::test]
async fn proxy_and_direct_providers_serve_movies_series_and_anime() {
    let state = Arc::new(MockState::default());
    let base = spawn_mock_providers(Arc::clone(&state)).await;

    let radarr =
        RadarrProxyProvider::new(RadarrProxyConfig::with_base_url(format!("{base}/radarr")))
            .unwrap();
    let movie_hits = radarr
        .search(&MetadataQuery {
            text: "Inception".to_owned(),
            kind: Some(MediaKind::Movie),
            year: Some(2010),
        })
        .await
        .unwrap();
    assert_eq!(movie_hits.len(), 1);
    assert_eq!(movie_hits[0].external_ids.tmdb, Some(27205));
    assert_eq!(
        movie_hits[0].external_ids.imdb.as_deref(),
        Some("tt1375666")
    );

    let movie_by_imdb = radarr
        .fetch_title(
            &ExternalIds {
                imdb: Some("tt1375666".to_owned()),
                ..ExternalIds::default()
            },
            MediaKind::Movie,
        )
        .await
        .unwrap();
    assert_eq!(movie_by_imdb.name, "Inception");
    assert_eq!(movie_by_imdb.external_ids.tmdb, Some(27205));

    let skyhook =
        SkyHookProvider::new(SkyHookConfig::with_base_url(format!("{base}/skyhook"))).unwrap();
    let anime_hits = skyhook
        .search(&MetadataQuery {
            text: "Frieren".to_owned(),
            kind: None,
            year: Some(2023),
        })
        .await
        .unwrap();
    assert_eq!(anime_hits.len(), 1);
    assert_eq!(anime_hits[0].kind, MediaKind::Anime);
    assert_eq!(anime_hits[0].external_ids.tvdb, Some(424536));
    assert_eq!(anime_hits[0].external_ids.anilist, Some(154587));
    assert_eq!(anime_hits[0].external_ids.mal, Some(52991));

    let tmdb_bearer = TmdbProvider::new(
        TmdbConfig::with_bearer_token("tmdb-bearer-token").with_base_url(format!("{base}/tmdb")),
    )
    .unwrap();
    let tmdb_movie = tmdb_bearer
        .fetch_title(
            &ExternalIds {
                tmdb: Some(27205),
                ..ExternalIds::default()
            },
            MediaKind::Movie,
        )
        .await
        .unwrap();
    assert_eq!(tmdb_movie.name, "Inception");
    assert!(tmdb_movie.aliases.contains(&"Origin".to_owned()));

    let anilist =
        AniListProvider::new(AniListConfig::with_endpoint(format!("{base}/anilist"))).unwrap();
    let al_title = anilist
        .fetch_title(
            &ExternalIds {
                anilist: Some(154587),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();
    assert_eq!(al_title.name, "Frieren: Beyond Journey's End");
    assert_eq!(al_title.aired_episode_count, Some(28));
    assert_eq!(al_title.episodes.len(), 2);

    let mal = MalProvider::new(
        MalConfig::with_client_id("mal-secret-client").with_base_url(format!("{base}/mal")),
    )
    .unwrap();
    let mal_title = mal
        .fetch_title(
            &ExternalIds {
                mal: Some(52991),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();
    assert_eq!(mal_title.name, "Sousou no Frieren");
    assert_eq!(mal_title.aired_episode_count, Some(28));

    let anidb = AniDbProvider::new(
        AniDbConfig::new("anidb-secret-client", 1).with_base_url(format!("{base}/anidb")),
    )
    .unwrap();
    let anidb_title = anidb
        .fetch_title(
            &ExternalIds {
                anidb: Some(17617),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();
    assert_eq!(anidb_title.name, "Frieren: Beyond Journey's End");
    assert_eq!(anidb_title.episodes.len(), 2);
    assert_eq!(anidb_title.episodes[0].season_number, 0);
    assert_eq!(anidb_title.episodes[1].season_number, 1);
    assert_eq!(anidb_title.episodes[1].absolute_number, Some(1));
}

#[tokio::test]
async fn per_kind_fallback_and_tvdb_token_refresh_work_transparently() {
    let state = Arc::new(MockState {
        skyhook_fail: true,
        radarr_fail: true,
        tvdb_login_calls: AtomicUsize::new(0),
        tvdb_reject_first_token: true,
        tmdb_calls: AtomicUsize::new(0),
    });
    let base = spawn_mock_providers(Arc::clone(&state)).await;

    let radarr = Arc::new(
        RadarrProxyProvider::new(RadarrProxyConfig::with_base_url(format!("{base}/radarr")))
            .unwrap(),
    );
    let tmdb = Arc::new(
        TmdbProvider::new(
            TmdbConfig::with_api_key("tmdb-secret-key").with_base_url(format!("{base}/tmdb")),
        )
        .unwrap(),
    );
    let skyhook = Arc::new(
        SkyHookProvider::new(SkyHookConfig::with_base_url(format!("{base}/skyhook"))).unwrap(),
    );
    let tvdb = Arc::new(
        TvdbProvider::new(TvdbConfig::new("tvdb-secret-key").with_base_url(format!("{base}/tvdb")))
            .unwrap(),
    );
    let anilist = Arc::new(
        AniListProvider::new(AniListConfig::with_endpoint(format!("{base}/anilist"))).unwrap(),
    );

    let config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Movie, vec![radarr, tmdb])
        .with_sources_for(
            MediaKind::Series,
            vec![Arc::clone(&skyhook) as Arc<dyn MetadataSource>, tvdb],
        )
        .with_sources_for(MediaKind::Anime, vec![skyhook, anilist]);

    let router = MetadataRouter::new(config, Arc::new(InMemoryMetadataCache::new()));

    let movie = router
        .fetch_title(
            &ExternalIds {
                tmdb: Some(27205),
                ..ExternalIds::default()
            },
            MediaKind::Movie,
        )
        .await
        .unwrap();
    assert_eq!(movie.name, "Inception");

    let series = router
        .fetch_title(
            &ExternalIds {
                tvdb: Some(371980),
                ..ExternalIds::default()
            },
            MediaKind::Series,
        )
        .await
        .unwrap();
    assert_eq!(series.name, "Severance");
    assert_eq!(series.episodes.len(), 1);
    assert_eq!(state.tvdb_login_calls.load(Ordering::SeqCst), 2);

    let anime = router
        .fetch_title(
            &ExternalIds {
                anilist: Some(154587),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap();
    assert_eq!(anime.name, "Frieren: Beyond Journey's End");
    assert_eq!(anime.aired_episode_count, Some(28));
}

#[tokio::test]
async fn secrets_are_redacted_in_debug_and_transport_errors() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = listener.local_addr().unwrap();
    drop(listener);

    let tmdb_secret = "TMDB_SUPER_SECRET_KEY_987654";
    let tvdb_secret = "TVDB_SUPER_SECRET_KEY_123456";
    let tvdb_pin = "TVDB_PIN_9988";
    let mal_secret = "MAL_CLIENT_SECRET_554433";
    let anilist_secret = "ANILIST_BEARER_SECRET_776655";
    let anidb_secret = "ANIDB_CLIENT_SECRET_112233";

    let mut tmdb_cfg =
        TmdbConfig::with_api_key(tmdb_secret).with_base_url(format!("http://{dead_addr}/3"));
    tmdb_cfg.timeout = Duration::from_secs(2);
    let tmdb = TmdbProvider::new(tmdb_cfg.clone()).unwrap();

    let mut tvdb_cfg = TvdbConfig::new(tvdb_secret)
        .with_pin(tvdb_pin)
        .with_base_url(format!("http://{dead_addr}/v4"));
    tvdb_cfg.timeout = Duration::from_secs(2);
    let tvdb = TvdbProvider::new(tvdb_cfg.clone()).unwrap();

    let mal_cfg =
        MalConfig::with_client_id(mal_secret).with_base_url(format!("http://{dead_addr}"));
    let mal = MalProvider::new(mal_cfg.clone()).unwrap();

    let anilist_cfg = AniListConfig::with_endpoint(format!("http://{dead_addr}/graphql"))
        .with_access_token(anilist_secret);
    let anilist = AniListProvider::new(anilist_cfg.clone()).unwrap();

    let anidb_cfg = AniDbConfig::new(anidb_secret, 1).with_base_url(format!("http://{dead_addr}"));
    let anidb = AniDbProvider::new(anidb_cfg.clone()).unwrap();

    let debug_blob = format!(
        "{tmdb_cfg:?} {tmdb:?} {tvdb_cfg:?} {tvdb:?} {mal_cfg:?} {mal:?} {anilist_cfg:?} {anilist:?} {anidb_cfg:?} {anidb:?}"
    );
    for secret in [
        tmdb_secret,
        tvdb_secret,
        tvdb_pin,
        mal_secret,
        anilist_secret,
        anidb_secret,
    ] {
        assert!(
            !debug_blob.contains(secret),
            "Debug output leaked secret: {secret}"
        );
    }

    let tmdb_err = tmdb
        .search(&MetadataQuery {
            text: "Inception".to_owned(),
            kind: Some(MediaKind::Movie),
            year: None,
        })
        .await
        .unwrap_err();
    let tmdb_err_str = format!("{tmdb_err} | {tmdb_err:?}");
    assert!(
        !tmdb_err_str.contains(tmdb_secret) && !tmdb_err_str.contains("api_key="),
        "TMDB transport error leaked secret: {tmdb_err_str}"
    );

    let tvdb_err = tvdb
        .fetch_title(
            &ExternalIds {
                tvdb: Some(12345),
                ..ExternalIds::default()
            },
            MediaKind::Series,
        )
        .await
        .unwrap_err();
    let tvdb_err_str = format!("{tvdb_err} | {tvdb_err:?}");
    assert!(
        !tvdb_err_str.contains(tvdb_secret) && !tvdb_err_str.contains(tvdb_pin),
        "TVDB transport error leaked secret: {tvdb_err_str}"
    );

    let anidb_err = anidb
        .fetch_title(
            &ExternalIds {
                anidb: Some(17617),
                ..ExternalIds::default()
            },
            MediaKind::Anime,
        )
        .await
        .unwrap_err();
    let anidb_err_str = format!("{anidb_err} | {anidb_err:?}");
    assert!(
        !anidb_err_str.contains(anidb_secret) && !anidb_err_str.contains("client="),
        "AniDB transport error leaked secret: {anidb_err_str}"
    );

    let redacted = redact_url("https://alice:hunter2@proxy.example/v1/movie?api_key=XYZ#frag");
    assert_eq!(redacted, "https://proxy.example/v1/movie");

    let _: &dyn MetadataSource = &tmdb;
    let _: &dyn MetadataSource = &tvdb;
    let _: &dyn MetadataSource = &mal;
    let _: &dyn MetadataSource = &anilist;
    let _: &dyn MetadataSource = &anidb;
    assert!(matches!(tmdb_err, ExtensionError::Unavailable { .. }));
}
