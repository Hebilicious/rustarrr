use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use rustarrr_domain::{ExternalIds, MediaKind, MetadataQuery, MetadataSource};
use rustarrr_meta::{
    CacheTtls, Clock, FribbClient, MetadataRouter, MetadataRouterConfig, RadarrProxyConfig,
    RadarrProxyProvider, SkyHookConfig, SkyHookProvider, SurrealMetadataCache, XemClient,
};
use rustarrr_store::Store;
use serde_json::json;
use tempfile::TempDir;
use tokio::net::TcpListener;

struct ManualClock {
    now: RwLock<DateTime<Utc>>,
}

impl ManualClock {
    fn new(start: DateTime<Utc>) -> Self {
        Self {
            now: RwLock::new(start),
        }
    }

    fn advance(&self, delta: ChronoDuration) {
        let mut guard = self.now.write().unwrap();
        *guard += delta;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.read().unwrap()
    }
}

#[derive(Default)]
struct CountingServer {
    movie_hits: AtomicUsize,
    search_hits: AtomicUsize,
    fribb_hits: AtomicUsize,
    xem_hits: AtomicUsize,
}

async fn spawn_counting_server(state: Arc<CountingServer>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let app = Router::new()
        .route("/radarr/v1/search", get(handle_search))
        .route("/radarr/v1/movie/{id}", get(handle_movie))
        .route("/fribb/anime-list-full.json", get(handle_fribb))
        .route("/xem/map/all", get(handle_xem))
        .with_state(state);

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    format!("http://{addr}")
}

async fn handle_search(State(state): State<Arc<CountingServer>>) -> impl IntoResponse {
    let call = state.search_hits.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        Json(json!([
            {
                "Title": format!("Inception (fetch {call})"),
                "Year": 2010,
                "TmdbId": 27205,
                "ImdbId": "tt1375666"
            }
        ])),
    )
}

async fn handle_movie(State(state): State<Arc<CountingServer>>) -> impl IntoResponse {
    let call = state.movie_hits.fetch_add(1, Ordering::SeqCst) + 1;
    (
        StatusCode::OK,
        Json(json!({
            "Title": format!("Inception v{call}"),
            "Year": 2010,
            "TmdbId": 27205,
            "ImdbId": "tt1375666"
        })),
    )
}

async fn handle_fribb(State(state): State<Arc<CountingServer>>) -> impl IntoResponse {
    state.fribb_hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(json!([
            {
                "type": "TV",
                "tvdb_id": 331753,
                "anidb_id": 12665,
                "anilist_id": 97940,
                "mal_id": 34572,
                "themoviedb_id": {"tv": 73223},
                "imdb_id": ["tt7441658"],
                "season": {"tvdb": 1, "tmdb": 1}
            }
        ])),
    )
}

async fn handle_xem(State(state): State<Arc<CountingServer>>) -> impl IntoResponse {
    state.xem_hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(json!({
            "result": "success",
            "data": [
                {
                    "tvdb": {"season": 2, "episode": 1, "absolute": 171},
                    "scene": {"season": 2, "episode": 1, "absolute": 1}
                }
            ]
        })),
    )
}

#[tokio::test]
async fn surreal_cache_hits_expires_purges_and_persists_across_reopen() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("meta-cache.db");

    let server_state = Arc::new(CountingServer::default());
    let base = spawn_counting_server(Arc::clone(&server_state)).await;
    let start = Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap();
    let clock = Arc::new(ManualClock::new(start));

    let ttls = CacheTtls {
        search: Duration::from_secs(600),
        title: Duration::from_secs(1200),
        mapping: Duration::from_secs(3600),
    };

    let store = Store::connect_surrealkv(&db_path).await.unwrap();
    let cache = Arc::new(SurrealMetadataCache::new(store.clone()));

    let radarr = Arc::new(
        RadarrProxyProvider::new(RadarrProxyConfig::with_base_url(format!("{base}/radarr")))
            .unwrap(),
    );
    let config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Movie, vec![radarr])
        .with_fribb(
            FribbClient::new(
                format!("{base}/fribb/anime-list-full.json"),
                Duration::from_secs(5),
            )
            .unwrap(),
        )
        .with_xem(XemClient::new(format!("{base}/xem"), Duration::from_secs(5)).unwrap())
        .with_ttls(ttls);

    let router =
        MetadataRouter::new(config, cache).with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    let query = MetadataQuery {
        text: "Inception".to_owned(),
        kind: Some(MediaKind::Movie),
        year: Some(2010),
    };
    let s1 = router.search(&query).await.unwrap();
    let s2 = router.search(&query).await.unwrap();
    assert_eq!(s1, s2);
    assert_eq!(server_state.search_hits.load(Ordering::SeqCst), 1);

    let ids = ExternalIds {
        tmdb: Some(27205),
        ..ExternalIds::default()
    };
    let m1 = router.fetch_title(&ids, MediaKind::Movie).await.unwrap();
    let m2 = router.fetch_title(&ids, MediaKind::Movie).await.unwrap();
    assert_eq!(m1.name, "Inception v1");
    assert_eq!(m2.name, "Inception v1");
    assert_eq!(server_state.movie_hits.load(Ordering::SeqCst), 1);

    let m_by_imdb = router
        .fetch_title(
            &ExternalIds {
                imdb: Some("tt1375666".to_owned()),
                ..ExternalIds::default()
            },
            MediaKind::Movie,
        )
        .await
        .unwrap();
    assert_eq!(m_by_imdb.name, "Inception v1");
    assert_eq!(server_state.movie_hits.load(Ordering::SeqCst), 1);

    let _ = router.fetch_fribb_index().await.unwrap();
    let _ = router.fetch_fribb_index().await.unwrap();
    assert_eq!(server_state.fribb_hits.load(Ordering::SeqCst), 1);

    let _ = router.fetch_xem_mapping("tvdb", 331753).await.unwrap();
    let _ = router.fetch_xem_mapping("tvdb", 331753).await.unwrap();
    assert_eq!(server_state.xem_hits.load(Ordering::SeqCst), 1);

    clock.advance(ChronoDuration::seconds(601));
    let purged = router.purge_expired_cache().await.unwrap();
    assert_eq!(purged, 1);

    let s3 = router.search(&query).await.unwrap();
    assert_eq!(s3[0].name, "Inception (fetch 2)");
    assert_eq!(server_state.search_hits.load(Ordering::SeqCst), 2);

    let m3 = router.fetch_title(&ids, MediaKind::Movie).await.unwrap();
    assert_eq!(m3.name, "Inception v1");
    assert_eq!(server_state.movie_hits.load(Ordering::SeqCst), 1);

    drop(router);
    store.shutdown().await.unwrap();

    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    let reopened_store = Store::connect_surrealkv(&db_path).await.unwrap();
    let reopened_cache = Arc::new(SurrealMetadataCache::new(reopened_store.clone()));
    let dead_radarr = Arc::new(
        RadarrProxyProvider::new(RadarrProxyConfig::with_base_url(format!(
            "http://{dead_addr}/radarr"
        )))
        .unwrap(),
    );
    let dead_skyhook = Arc::new(
        SkyHookProvider::new(SkyHookConfig::with_base_url(format!(
            "http://{dead_addr}/skyhook"
        )))
        .unwrap(),
    );
    let reopened_config = MetadataRouterConfig::empty()
        .with_sources_for(MediaKind::Movie, vec![dead_radarr])
        .with_sources_for(MediaKind::Anime, vec![dead_skyhook])
        .with_fribb(
            FribbClient::new(format!("http://{dead_addr}/fribb"), Duration::from_secs(2)).unwrap(),
        )
        .with_xem(
            XemClient::new(format!("http://{dead_addr}/xem"), Duration::from_secs(2)).unwrap(),
        )
        .with_ttls(ttls);

    let reopened_router = MetadataRouter::new(reopened_config, reopened_cache)
        .with_clock(Arc::clone(&clock) as Arc<dyn Clock>);

    let persisted_movie = reopened_router
        .fetch_title(&ids, MediaKind::Movie)
        .await
        .unwrap();
    assert_eq!(persisted_movie.name, "Inception v1");

    let persisted_fribb = reopened_router.fetch_fribb_index().await.unwrap();
    assert_eq!(persisted_fribb.entries().len(), 1);
    assert_eq!(persisted_fribb.entries()[0].tvdb_id, Some(331753));

    let persisted_xem = reopened_router
        .fetch_xem_mapping("tvdb", 331753)
        .await
        .unwrap();
    assert_eq!(persisted_xem.rows.len(), 1);
    assert_eq!(persisted_xem.rows[0].tvdb.unwrap().absolute, Some(171));

    clock.advance(ChronoDuration::seconds(700));
    assert!(
        reopened_router
            .fetch_title(&ids, MediaKind::Movie)
            .await
            .is_err()
    );

    drop(reopened_router);
    reopened_store.shutdown().await.unwrap();
}
