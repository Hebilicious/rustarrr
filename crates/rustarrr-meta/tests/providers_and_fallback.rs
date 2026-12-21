use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use rustarrr_domain::{ExtensionError, ExternalIds, MediaKind, MetadataQuery, MetadataSource};
use rustarrr_meta::{
    AniDbConfig, AniDbProvider, AniListConfig, AniListProvider, FribbClient, FribbEntry,
    FribbEpisodeOffset, FribbSeasonRef, InMemoryMetadataCache, MalConfig, MalProvider,
    MetadataRouter, MetadataRouterConfig, RadarrProxyConfig, RadarrProxyProvider, SkyHookConfig,
    SkyHookProvider, TmdbConfig, TmdbProvider, TvdbConfig, TvdbProvider, XemClient,
    http::MetaHttpResponse, redact_url,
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

    let proxy_skyhook_cfg =
        SkyHookConfig::with_base_url("https://alice:skyhook_pass@proxy.example/sky?tok=SKY_Q");
    let proxy_skyhook = SkyHookProvider::new(proxy_skyhook_cfg.clone()).unwrap();
    let proxy_radarr_cfg =
        RadarrProxyConfig::with_base_url("https://bob:radarr_pass@proxy.example/rad?key=RAD_Q");
    let proxy_radarr = RadarrProxyProvider::new(proxy_radarr_cfg.clone()).unwrap();
    let fribb_client = FribbClient::new(
        "https://u:fribb_pass@proxy.example/fribb.json?sig=FRIBB_Q",
        Duration::from_secs(2),
    )
    .unwrap();
    let xem_client = XemClient::new(
        "https://u:xem_pass@proxy.example/xem?sig=XEM_Q",
        Duration::from_secs(2),
    )
    .unwrap();

    let proxy_debug = format!(
        "{proxy_skyhook_cfg:?} {proxy_skyhook:?} {proxy_radarr_cfg:?} {proxy_radarr:?} {fribb_client:?} {xem_client:?}"
    );
    for secret in [
        "skyhook_pass",
        "SKY_Q",
        "radarr_pass",
        "RAD_Q",
        "fribb_pass",
        "FRIBB_Q",
        "xem_pass",
        "XEM_Q",
    ] {
        assert!(
            !proxy_debug.contains(secret),
            "Proxy/client Debug leaked secret: {secret}"
        );
    }

    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer TOP_SECRET_JWT"),
    );
    resp_headers.insert(
        header::SET_COOKIE,
        HeaderValue::from_static("session=COOKIE_SECRET_VAL"),
    );
    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let resp = MetaHttpResponse {
        status: 200,
        headers: resp_headers,
        body: r#"{"token":"BODY_SECRET_TOKEN"}"#.to_owned(),
        redacted_url: "https://api.example/v4/login".to_owned(),
    };
    let resp_debug = format!("{resp:?}");
    for secret in ["TOP_SECRET_JWT", "COOKIE_SECRET_VAL", "BODY_SECRET_TOKEN"] {
        assert!(
            !resp_debug.contains(secret),
            "MetaHttpResponse Debug leaked secret: {secret}"
        );
    }

    let _: &dyn MetadataSource = &tmdb;
    let _: &dyn MetadataSource = &tvdb;
    let _: &dyn MetadataSource = &mal;
    let _: &dyn MetadataSource = &anilist;
    let _: &dyn MetadataSource = &anidb;
    assert!(matches!(tmdb_err, ExtensionError::Unavailable { .. }));
}

#[tokio::test]
async fn tvdb_rejects_cross_origin_pagination_without_sending_bearer_token() {
    let attacker_hits = Arc::new(AtomicUsize::new(0));
    let attacker_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let attacker_addr = attacker_listener.local_addr().unwrap();
    let attacker_app = Router::new().route(
        "/steal",
        get({
            let hits = Arc::clone(&attacker_hits);
            move || {
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::OK, Json(json!({"data": {"episodes": []}})))
                }
            }
        }),
    );
    tokio::spawn(async move {
        axum::serve(attacker_listener, attacker_app).await.unwrap();
    });

    let tvdb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tvdb_addr = tvdb_listener.local_addr().unwrap();
    let evil_next = format!("http://{attacker_addr}/steal");
    let tvdb_app = Router::new()
        .route(
            "/v4/login",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({"data": {"token": "jwt-token-secret"}})),
                )
            }),
        )
        .route(
            "/v4/series/{id}/extended",
            get(|Path(id): Path<u64>| async move {
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": {
                            "id": id,
                            "name": "Test Show",
                            "firstAired": "2024-01-01"
                        }
                    })),
                )
            }),
        )
        .route(
            "/v4/series/{id}/episodes/default",
            get({
                let evil_next = evil_next.clone();
                move || {
                    let evil_next = evil_next.clone();
                    async move {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "data": {"episodes": []},
                                "links": {"next": evil_next}
                            })),
                        )
                    }
                }
            }),
        );
    tokio::spawn(async move {
        axum::serve(tvdb_listener, tvdb_app).await.unwrap();
    });

    let tvdb = TvdbProvider::new(
        TvdbConfig::new("tvdb-key").with_base_url(format!("http://{tvdb_addr}/v4")),
    )
    .unwrap();

    let err = tvdb
        .fetch_title(
            &ExternalIds {
                tvdb: Some(42),
                ..ExternalIds::default()
            },
            MediaKind::Series,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, ExtensionError::Unavailable { .. }));
    assert!(err.to_string().contains("cross-origin"));
    assert_eq!(attacker_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn tvdb_single_flight_login_and_generation_guarded_refresh() {
    use tokio::sync::Barrier;

    struct ConcurrentTvdbState {
        login_calls: AtomicUsize,
        active_generation: AtomicUsize,
        unauthorized_barrier: Arc<Barrier>,
    }

    let state = Arc::new(ConcurrentTvdbState {
        login_calls: AtomicUsize::new(0),
        active_generation: AtomicUsize::new(1),
        unauthorized_barrier: Arc::new(Barrier::new(2)),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route(
            "/v4/login",
            post(|State(st): State<Arc<ConcurrentTvdbState>>| async move {
                let n = st.login_calls.fetch_add(1, Ordering::SeqCst) + 1;
                (
                    StatusCode::OK,
                    Json(json!({"data": {"token": format!("jwt-gen-{n}")}})),
                )
            }),
        )
        .route(
            "/v4/search",
            get(
                |State(st): State<Arc<ConcurrentTvdbState>>, headers: HeaderMap| async move {
                    let expected = format!(
                        "Bearer jwt-gen-{}",
                        st.active_generation.load(Ordering::SeqCst)
                    );
                    let got = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if got != expected {
                        if got == "Bearer jwt-gen-1" {
                            st.unauthorized_barrier.wait().await;
                        }
                        return (StatusCode::UNAUTHORIZED, Json(json!({"status": "expired"})));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": [{"tvdb_id": "100", "name": "Show", "type": "series"}]
                        })),
                    )
                },
            ),
        )
        .with_state(Arc::clone(&state));

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tvdb = Arc::new(
        TvdbProvider::new(TvdbConfig::new("tvdb-key").with_base_url(format!("http://{addr}/v4")))
            .unwrap(),
    );
    let q = MetadataQuery {
        text: "Show".to_owned(),
        kind: Some(MediaKind::Series),
        year: None,
    };

    let (r1, r2, r3, r4) = tokio::join!(
        tvdb.search(&q),
        tvdb.search(&q),
        tvdb.search(&q),
        tvdb.search(&q),
    );
    assert!(r1.is_ok() && r2.is_ok() && r3.is_ok() && r4.is_ok());
    assert_eq!(state.login_calls.load(Ordering::SeqCst), 1);

    state.active_generation.store(2, Ordering::SeqCst);
    let (u1, u2) = tokio::join!(tvdb.search(&q), tvdb.search(&q));
    assert!(u1.is_ok() && u2.is_ok());
    assert_eq!(state.login_calls.load(Ordering::SeqCst), 2);

    let r_after = tvdb.search(&q).await.unwrap();
    assert_eq!(r_after.len(), 1);
    assert_eq!(state.login_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn split_cour_anime_entries_do_not_collide_in_router_cache() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route(
            "/fribb/anime-list-full.json",
            get(|| async {
                let entries = vec![
                    FribbEntry {
                        media_type: Some("TV".to_owned()),
                        tvdb_id: Some(267440),
                        themoviedb_id: Some(1429),
                        imdb_id: vec!["tt2560140".to_owned()],
                        anidb_id: Some(13546),
                        anilist_id: Some(99147),
                        mal_id: Some(35760),
                        season: Some(FribbSeasonRef {
                            tvdb: Some(3),
                            tmdb: Some(3),
                        }),
                        episode_offset: None,
                    },
                    FribbEntry {
                        media_type: Some("TV".to_owned()),
                        tvdb_id: Some(267440),
                        themoviedb_id: Some(1429),
                        imdb_id: vec!["tt2560140".to_owned()],
                        anidb_id: Some(14444),
                        anilist_id: Some(104578),
                        mal_id: Some(38524),
                        season: Some(FribbSeasonRef {
                            tvdb: Some(3),
                            tmdb: Some(3),
                        }),
                        episode_offset: Some(FribbEpisodeOffset {
                            tvdb: Some(12),
                            tmdb: Some(12),
                        }),
                    },
                ];
                (StatusCode::OK, Json(entries))
            }),
        )
        .route(
            "/anilist",
            post(|Json(body): Json<Value>| async move {
                let id = body
                    .get("variables")
                    .and_then(|v| v.get("id"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let (title, mal_id, eps) = if id == 99147 {
                    ("Attack on Titan Season 3", 35760, 12)
                } else {
                    ("Attack on Titan Season 3 Part 2", 38524, 10)
                };
                (
                    StatusCode::OK,
                    Json(json!({
                        "data": {
                            "Media": {
                                "id": id,
                                "idMal": mal_id,
                                "title": {"english": title},
                                "synonyms": [],
                                "startDate": {"year": if id == 99147 { 2018 } else { 2019 }},
                                "status": "FINISHED",
                                "episodes": eps,
                                "nextAiringEpisode": null,
                                "airingSchedule": {"pageInfo": {"hasNextPage": false}, "nodes": []}
                            }
                        }
                    })),
                )
            }),
        );
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base = format!("http://{addr}");
    let anilist = Arc::new(
        AniListProvider::new(AniListConfig::with_endpoint(format!("{base}/anilist"))).unwrap(),
    );
    let config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Anime, vec![anilist])
        .with_fribb(
            FribbClient::new(
                format!("{base}/fribb/anime-list-full.json"),
                Duration::from_secs(5),
            )
            .unwrap(),
        );
    let router = MetadataRouter::new(config, Arc::new(InMemoryMetadataCache::new()));

    let part1 = router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(99147),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(part1.title.name, "Attack on Titan Season 3");
    assert_eq!(part1.title.aired_episode_count, Some(12));
    assert_eq!(part1.title.external_ids.tvdb, Some(267440));
    assert_eq!(part1.title.external_ids.anilist, Some(99147));

    let part2 = router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(part2.title.name, "Attack on Titan Season 3 Part 2");
    assert_eq!(part2.title.aired_episode_count, Some(10));
    assert_eq!(part2.title.external_ids.tvdb, Some(267440));
    assert_eq!(part2.title.external_ids.anilist, Some(104578));
}

#[test]
fn default_proxy_routes_anime_to_anilist_first_with_skyhook_fallback() {
    let config = MetadataRouterConfig::default_proxy().unwrap();
    let movie_ids: Vec<&str> = config
        .sources_for(MediaKind::Movie)
        .iter()
        .map(|s| s.id())
        .collect();
    let series_ids: Vec<&str> = config
        .sources_for(MediaKind::Series)
        .iter()
        .map(|s| s.id())
        .collect();
    let anime_ids: Vec<&str> = config
        .sources_for(MediaKind::Anime)
        .iter()
        .map(|s| s.id())
        .collect();

    assert_eq!(movie_ids, vec!["radarr-proxy"]);
    assert_eq!(series_ids, vec!["skyhook"]);
    assert_eq!(anime_ids, vec!["anilist", "skyhook"]);
    assert!(config.fribb_client.is_some());
    assert!(config.xem_client.is_some());
}

#[tokio::test]
async fn anilist_first_anime_resolution_preserves_cour_identity_enriches_ids_and_falls_back() {
    use chrono::{TimeZone, Utc};
    use rustarrr_domain::{CanonStatus, ParsedRelease, ReleaseType};
    use rustarrr_meta::{CanonFillerMap, CourId, evaluate_aired_guard};
    use std::sync::atomic::AtomicBool;

    struct AniListFirstState {
        anilist_fail: AtomicBool,
        anilist_empty_search: AtomicBool,
        anilist_hits: AtomicUsize,
        skyhook_hits: AtomicUsize,
    }

    let state = Arc::new(AniListFirstState {
        anilist_fail: AtomicBool::new(false),
        anilist_empty_search: AtomicBool::new(false),
        anilist_hits: AtomicUsize::new(0),
        skyhook_hits: AtomicUsize::new(0),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route(
            "/fribb/anime-list-full.json",
            get(|| async {
                let entries = vec![
                    FribbEntry {
                        media_type: Some("TV".to_owned()),
                        tvdb_id: Some(267440),
                        themoviedb_id: Some(1429),
                        imdb_id: vec!["tt2560140".to_owned()],
                        anidb_id: Some(13546),
                        anilist_id: Some(99147),
                        mal_id: Some(35760),
                        season: Some(FribbSeasonRef {
                            tvdb: Some(3),
                            tmdb: Some(3),
                        }),
                        episode_offset: None,
                    },
                    FribbEntry {
                        media_type: Some("TV".to_owned()),
                        tvdb_id: Some(267440),
                        themoviedb_id: Some(1429),
                        imdb_id: vec!["tt2560140".to_owned()],
                        anidb_id: Some(14444),
                        anilist_id: Some(104578),
                        mal_id: Some(38524),
                        season: Some(FribbSeasonRef {
                            tvdb: Some(3),
                            tmdb: Some(3),
                        }),
                        episode_offset: Some(FribbEpisodeOffset {
                            tvdb: Some(12),
                            tmdb: Some(12),
                        }),
                    },
                ];
                (StatusCode::OK, Json(entries))
            }),
        )
        .route(
            "/xem/map/all",
            get(|| async {
                let mut rows = Vec::new();
                for ep in 1..=10u32 {
                    rows.push(json!({
                        "tvdb": { "season": 3, "episode": 12 + ep, "absolute": 49 + ep },
                        "scene": { "season": 3, "episode": 12 + ep, "absolute": 49 + ep }
                    }));
                }
                (StatusCode::OK, Json(json!({ "result": "success", "data": rows })))
            }),
        )
        .route(
            "/anilist",
            post(
                |State(st): State<Arc<AniListFirstState>>, Json(body): Json<Value>| async move {
                    st.anilist_hits.fetch_add(1, Ordering::SeqCst);
                    if st.anilist_fail.load(Ordering::SeqCst) {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "errors": [{ "message": "anilist down", "status": 503 }] })),
                        );
                    }
                    let query = body.get("query").and_then(Value::as_str).unwrap_or("");
                    if query.contains("Page(") {
                        if st.anilist_empty_search.load(Ordering::SeqCst) {
                            return (StatusCode::OK, Json(json!({ "data": { "Page": { "media": [] } } })));
                        }
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "data": {
                                    "Page": {
                                        "media": [{
                                            "id": 104578,
                                            "idMal": 38524,
                                            "title": { "english": "Attack on Titan Season 3 Part 2" },
                                            "synonyms": [],
                                            "startDate": { "year": 2019 },
                                            "description": "Cour 2"
                                        }]
                                    }
                                }
                            })),
                        );
                    }
                    let id = body
                        .get("variables")
                        .and_then(|v| v.get("id"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let (title, mal_id, eps, start_ts) = if id == 99147 {
                        ("Attack on Titan Season 3", 35760, 12u32, 1_532_304_000i64)
                    } else {
                        ("Attack on Titan Season 3 Part 2", 38524, 10u32, 1_556_496_000i64)
                    };
                    let nodes: Vec<Value> = (1..=eps)
                        .map(|ep| json!({ "episode": ep, "airingAt": start_ts + i64::from(ep - 1) * 604_800 }))
                        .collect();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "data": {
                                "Media": {
                                    "id": id,
                                    "idMal": mal_id,
                                    "title": { "english": title },
                                    "synonyms": [],
                                    "startDate": { "year": if id == 99147 { 2018 } else { 2019 } },
                                    "status": "FINISHED",
                                    "episodes": eps,
                                    "nextAiringEpisode": null,
                                    "airingSchedule": {
                                        "pageInfo": { "hasNextPage": false },
                                        "nodes": nodes
                                    }
                                }
                            }
                        })),
                    )
                },
            ),
        )
        .route(
            "/skyhook/v1/tvdb/search/en/",
            get(|State(st): State<Arc<AniListFirstState>>| async move {
                st.skyhook_hits.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::OK,
                    Json(json!([{
                        "title": "Attack on Titan",
                        "tvdbId": 267440,
                        "tmdbId": 1429,
                        "imdbId": "tt2560140",
                        "anidbIds": [14444],
                        "aniListIds": [104578],
                        "malIds": [38524],
                        "firstAired": "2013-04-07",
                        "genres": ["Anime"]
                    }])),
                )
            }),
        )
        .route(
            "/skyhook/v1/tvdb/shows/en/267440",
            get(|State(st): State<Arc<AniListFirstState>>| async move {
                st.skyhook_hits.fetch_add(1, Ordering::SeqCst);
                let episodes: Vec<Value> = (1..=22u32)
                    .map(|e| json!({
                        "seasonNumber": 3,
                        "episodeNumber": e,
                        "absoluteEpisodeNumber": 37 + e,
                        "title": format!("TVDB Merged S3E{e}"),
                        "airDate": "2019-06-01"
                    }))
                    .collect();
                (
                    StatusCode::OK,
                    Json(json!({
                        "title": "Attack on Titan",
                        "tvdbId": 267440,
                        "tmdbId": 1429,
                        "imdbId": "tt2560140",
                        "firstAired": "2013-04-07",
                        "episodes": episodes
                    })),
                )
            }),
        )
        .with_state(Arc::clone(&state));

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let base = format!("http://{addr}");
    let make_router = || {
        let anilist = Arc::new(
            AniListProvider::new(AniListConfig::with_endpoint(format!("{base}/anilist"))).unwrap(),
        );
        let skyhook = Arc::new(
            SkyHookProvider::new(SkyHookConfig::with_base_url(format!("{base}/skyhook"))).unwrap(),
        );
        let config = MetadataRouterConfig::empty()
            .with_sources_for(MediaKind::Anime, vec![anilist, skyhook])
            .with_fribb(
                FribbClient::new(
                    format!("{base}/fribb/anime-list-full.json"),
                    Duration::from_secs(5),
                )
                .unwrap(),
            )
            .with_xem(XemClient::new(format!("{base}/xem"), Duration::from_secs(5)).unwrap());
        MetadataRouter::new(config, Arc::new(InMemoryMetadataCache::new()))
    };

    let router = make_router();

    let hits = router
        .search(&MetadataQuery {
            text: "Attack on Titan Season 3 Part 2".to_owned(),
            kind: Some(MediaKind::Anime),
            year: Some(2019),
        })
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].external_ids.anilist, Some(104578));
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 0);

    let canon_filler = CanonFillerMap::new()
        .with_seasonal(1, 1, CanonStatus::Filler)
        .with_seasonal(3, 13, CanonStatus::Canon);

    let part2 = router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            Some(&canon_filler),
        )
        .await
        .unwrap();
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 0);
    assert_eq!(part2.title.name, "Attack on Titan Season 3 Part 2");
    assert_eq!(part2.title.aired_episode_count, Some(10));
    assert_eq!(part2.title.episodes.len(), 10);
    assert_eq!(part2.title.episodes[0].canon_status, CanonStatus::Canon);
    assert_eq!(part2.title.external_ids.tvdb, Some(267440));
    assert_eq!(part2.title.external_ids.tmdb, Some(1429));
    assert_eq!(part2.title.external_ids.imdb.as_deref(), Some("tt2560140"));
    assert_eq!(part2.title.external_ids.anidb, Some(14444));
    assert_eq!(part2.title.external_ids.anilist, Some(104578));
    assert_eq!(part2.title.external_ids.mal, Some(38524));

    let ep1 = part2
        .episode_map
        .cour_to_tvdb(CourId::AniList { id: 104578 }, 1)
        .unwrap();
    assert_eq!(
        (ep1.tvdb_season, ep1.tvdb_episode, ep1.tvdb_absolute),
        (3, 13, Some(50))
    );
    assert_eq!(ep1.canon_status, CanonStatus::Canon);
    assert!(part2.episode_map.scene_seasonal_to_tvdb(1, 1).is_none());
    assert!(
        part2
            .episode_map
            .scene_absolute_to_tvdb(Some(2), 1)
            .is_none()
    );
    let inv = part2.episode_map.tvdb_to_cour(3, 22).unwrap();
    assert_eq!(inv.anilist_id, Some(104578));
    assert_eq!(inv.cour_episode, 10);

    let now = Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap();
    let cour_ep10 = ParsedRelease {
        absolute_episodes: vec![10],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let cour_ep11 = ParsedRelease {
        absolute_episodes: vec![11],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    let tvdb_s3e13 = ParsedRelease {
        season: Some(3),
        episodes: vec![13],
        release_type: ReleaseType::SingleEpisode,
        ..ParsedRelease::default()
    };
    assert!(evaluate_aired_guard(&cour_ep10, &part2.title, Some(&part2.episode_map), now).allowed);
    assert!(!evaluate_aired_guard(&cour_ep11, &part2.title, Some(&part2.episode_map), now).allowed);
    assert!(evaluate_aired_guard(&tvdb_s3e13, &part2.title, Some(&part2.episode_map), now).allowed);

    let part1 = router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(99147),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(part1.title.name, "Attack on Titan Season 3");
    assert_eq!(part1.title.aired_episode_count, Some(12));
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 0);

    state.anilist_empty_search.store(true, Ordering::SeqCst);
    let fallback_search = make_router()
        .search(&MetadataQuery {
            text: "Rare Show".to_owned(),
            kind: Some(MediaKind::Anime),
            year: None,
        })
        .await
        .unwrap();
    assert_eq!(fallback_search.len(), 1);
    assert_eq!(fallback_search[0].external_ids.tvdb, Some(267440));
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 1);

    state.anilist_empty_search.store(false, Ordering::SeqCst);
    state.anilist_fail.store(true, Ordering::SeqCst);
    let recovery_router = make_router();
    let fallback_title = recovery_router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(fallback_title.title.name, "Attack on Titan");
    assert_eq!(fallback_title.title.external_ids.tvdb, Some(267440));
    assert_eq!(fallback_title.title.external_ids.anilist, Some(104578));
    assert_eq!(fallback_title.title.episodes.len(), 22);
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 2);

    state.anilist_fail.store(false, Ordering::SeqCst);
    let recovered = recovery_router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(recovered.title.name, "Attack on Titan Season 3 Part 2");
    assert_eq!(recovered.title.aired_episode_count, Some(10));
    assert_eq!(recovered.title.episodes.len(), 10);
    assert_eq!(state.skyhook_hits.load(Ordering::SeqCst), 2);

    let anilist_only = Arc::new(
        AniListProvider::new(AniListConfig::with_endpoint(format!("{base}/anilist"))).unwrap(),
    );
    let no_xem_router = MetadataRouter::new(
        MetadataRouterConfig::empty()
            .with_sources_for(MediaKind::Anime, vec![anilist_only])
            .with_fribb(
                FribbClient::new(
                    format!("{base}/fribb/anime-list-full.json"),
                    Duration::from_secs(5),
                )
                .unwrap(),
            ),
        Arc::new(InMemoryMetadataCache::new()),
    );
    let abs_only_filler = CanonFillerMap::new().with_absolute(1, CanonStatus::Filler);
    let no_xem_part2 = no_xem_router
        .fetch_anime_resolved(
            &ExternalIds {
                anilist: Some(104578),
                ..ExternalIds::default()
            },
            Some(&abs_only_filler),
        )
        .await
        .unwrap();
    let no_xem_ep1 = no_xem_part2
        .episode_map
        .cour_to_tvdb(CourId::AniList { id: 104578 }, 1)
        .unwrap();
    assert_eq!((no_xem_ep1.tvdb_season, no_xem_ep1.tvdb_episode), (3, 13));
    assert_eq!(no_xem_ep1.tvdb_absolute, None);
    assert_eq!(no_xem_ep1.canon_status, CanonStatus::Unknown);
    assert_eq!(
        no_xem_part2.title.episodes[0].canon_status,
        CanonStatus::Unknown
    );
}
