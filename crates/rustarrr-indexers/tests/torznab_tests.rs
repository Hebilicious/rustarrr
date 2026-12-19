use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use rustarrr_domain::{ExtensionError, Indexer, IndexerQuery, MediaKind};
use rustarrr_indexers::{TorznabConfig, TorznabIndexer};
use tokio::net::TcpListener;

const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const HASH_C: &str = "cccccccccccccccccccccccccccccccccccccccc";
const HASH_D: &str = "dddddddddddddddddddddddddddddddddddddddd";

async fn spawn_torznab_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = Arc::new(format!("http://{addr}"));

    let app = Router::new()
        .route("/api", get(handle_api))
        .route("/download/301", get(handle_redirect_301))
        .route("/download/chain", get(handle_redirect_chain))
        .with_state(base.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    format!("http://{addr}/api")
}

async fn handle_api(
    State(base): State<Arc<String>>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if params.get("apikey").map(String::as_str) == Some("bad-key") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/xml")],
            r#"<?xml version="1.0" encoding="UTF-8"?><error code="100" description="Incorrect user credentials"/>"#.to_owned(),
        );
    }

    if params.get("t").map(String::as_str) == Some("caps") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/xml")],
            r#"<?xml version="1.0" encoding="UTF-8"?><caps><searching><search available="yes"/></searching></caps>"#.to_owned(),
        );
    }

    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:torznab="http://torznab.com/schemas/2015/feed">
  <channel>
    <title>Mock Torznab</title>
    <item>
      <title>Movie.Direct.Magnet.2025.1080p.WEB-DL</title>
      <guid>item-direct</guid>
      <link>magnet:?xt=urn:btih:{HASH_A}&amp;dn=Movie.Direct.Magnet</link>
      <pubDate>Sat, 19 Dec 2026 12:00:00 +0000</pubDate>
      <torznab:attr name="seeders" value="42"/>
      <torznab:attr name="peers" value="50"/>
      <torznab:attr name="size" value="2147483648"/>
      <torznab:attr name="category" value="2040"/>
    </item>
    <item>
      <title>Movie.Guid.Magnet.2025.1080p.BluRay</title>
      <guid>magnet:?xt=urn:btih:{HASH_B}&amp;dn=Movie.Guid.Magnet</guid>
      <pubDate>Sat, 19 Dec 2026 11:00:00 +0000</pubDate>
      <torznab:attr name="seeders" value="15"/>
      <torznab:attr name="peers" value="20"/>
      <torznab:attr name="size" value="4294967296"/>
      <torznab:attr name="category" value="2040"/>
    </item>
    <item>
      <title>Show.Infohash.Only.S01E02.1080p.WEB-DL</title>
      <guid>https://tracker.example/details/3</guid>
      <pubDate>Sat, 19 Dec 2026 10:00:00 +0000</pubDate>
      <torznab:attr name="infohash" value="{HASH_C}"/>
      <torznab:attr name="seeders" value="100"/>
      <torznab:attr name="peers" value="110"/>
      <torznab:attr name="size" value="1073741824"/>
      <torznab:attr name="category" value="5040"/>
    </item>
    <item>
      <title>Movie.Redirect.301.2025.2160p.REMUX</title>
      <guid>https://tracker.example/details/4</guid>
      <link>{base}/download/301</link>
      <enclosure url="{base}/download/301" length="8589934592" type="application/x-bittorrent"/>
      <pubDate>Sat, 19 Dec 2026 09:00:00 +0000</pubDate>
      <torznab:attr name="seeders" value="7"/>
      <torznab:attr name="peers" value="9"/>
      <torznab:attr name="category" value="2045"/>
    </item>
  </channel>
</rss>"#
    );

    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        xml,
    )
}

async fn handle_redirect_301() -> impl IntoResponse {
    let target = format!("magnet:?xt=urn:btih:{HASH_D}&dn=Movie.Redirect.301");
    (
        StatusCode::MOVED_PERMANENTLY,
        [(header::LOCATION, HeaderValue::from_str(&target).unwrap())],
    )
}

async fn handle_redirect_chain() -> impl IntoResponse {
    (
        StatusCode::FOUND,
        [(header::LOCATION, HeaderValue::from_static("/download/301"))],
    )
}

#[tokio::test]
async fn torznab_resolves_direct_guid_infohash_and_301_magnet_redirects() {
    let api_url = spawn_torznab_server().await;
    let mut cfg = TorznabConfig::new("mock-torznab", &api_url);
    cfg.api_key = Some("good-key".to_owned());
    cfg.resolve_download_redirects = true;

    let indexer = TorznabIndexer::new(cfg).unwrap();
    indexer.test().await.unwrap();

    let releases = indexer
        .search(&IndexerQuery {
            text: Some("Movie".to_owned()),
            kind: Some(MediaKind::Movie),
            categories: vec![2040],
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(releases.len(), 4);

    assert_eq!(
        releases[0].magnet_uri.as_deref(),
        Some(format!("magnet:?xt=urn:btih:{HASH_A}&dn=Movie.Direct.Magnet").as_str())
    );
    assert_eq!(releases[0].info_hash.as_deref(), Some(HASH_A));
    assert_eq!(releases[0].seeders, Some(42));
    assert_eq!(releases[0].leechers, Some(8));
    assert_eq!(releases[0].size_bytes, Some(2_147_483_648));
    assert_eq!(releases[0].categories, vec![2040]);

    assert_eq!(
        releases[1].magnet_uri.as_deref(),
        Some(format!("magnet:?xt=urn:btih:{HASH_B}&dn=Movie.Guid.Magnet").as_str())
    );
    assert_eq!(releases[1].info_hash.as_deref(), Some(HASH_B));

    assert_eq!(releases[2].info_hash.as_deref(), Some(HASH_C));
    assert!(
        releases[2]
            .magnet_uri
            .as_deref()
            .unwrap()
            .starts_with(&format!("magnet:?xt=urn:btih:{HASH_C}&dn="))
    );

    assert_eq!(
        releases[3].magnet_uri.as_deref(),
        Some(format!("magnet:?xt=urn:btih:{HASH_D}&dn=Movie.Redirect.301").as_str())
    );
    assert_eq!(releases[3].info_hash.as_deref(), Some(HASH_D));
    assert_eq!(releases[3].size_bytes, Some(8_589_934_592));

    let chained_url = api_url.replace("/api", "/download/chain");
    let resolved = indexer.resolve_magnet(&chained_url).await.unwrap();
    assert_eq!(
        resolved.as_deref(),
        Some(format!("magnet:?xt=urn:btih:{HASH_D}&dn=Movie.Redirect.301").as_str())
    );
}

#[tokio::test]
async fn torznab_maps_error_100_to_unauthorized() {
    let api_url = spawn_torznab_server().await;
    let mut cfg = TorznabConfig::new("mock-torznab-auth", &api_url);
    cfg.api_key = Some("bad-key".to_owned());

    let indexer = TorznabIndexer::new(cfg).unwrap();
    let err = indexer.test().await.unwrap_err();
    assert!(matches!(err, ExtensionError::Unauthorized { .. }));
}

#[tokio::test]
async fn torznab_transport_error_never_leaks_api_key_or_query_string() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = listener.local_addr().unwrap();
    drop(listener);

    let secret = "supersecretapikey999";
    let mut cfg = TorznabConfig::new("dead-torznab", format!("http://{dead_addr}/api"));
    cfg.api_key = Some(secret.to_owned());
    let indexer = Arc::new(TorznabIndexer::new(cfg).unwrap());

    let err = indexer.feed().await.unwrap_err();
    let err_str = err.to_string();
    assert!(
        !err_str.contains(secret) && !err_str.contains("apikey="),
        "transport error leaked secret: {err_str}"
    );

    let mut manager = rustarrr_indexers::IndexerManager::new(
        rustarrr_indexers::BackoffPolicy::default(),
        std::time::Duration::from_secs(5),
    );
    manager.register(indexer);
    let _ = manager.search(&IndexerQuery::default()).await;
    let issues = manager.health_issues();
    assert_eq!(issues.len(), 1);
    assert!(
        !issues[0].cause.contains(secret) && !issues[0].cause.contains("apikey="),
        "health issue leaked secret: {}",
        issues[0].cause
    );
}
