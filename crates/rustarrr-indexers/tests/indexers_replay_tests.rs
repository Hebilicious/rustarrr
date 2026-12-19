use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use rustarrr_domain::{ExtensionError, Indexer, IndexerQuery, MediaKind};
use rustarrr_indexers::{
    CardigannDefinition, CardigannIndexer, CardigannOptions, DefinitionLoader, KnabenConfig,
    KnabenIndexer, SubsPleaseConfig, SubsPleaseIndexer,
};
use tokio::net::TcpListener;

const HASH_KNABEN: &str = "dafc8c076ca2f3ed376eeae7c76a0d6be2415c45";
const HASH_TPB: &str = "da299e62ca31efb5f88092dc7c42538e8147d7d0";
const HASH_YTS_1080: &str = "1111111111111111111111111111111111111111";
const HASH_YTS_2160: &str = "2222222222222222222222222222222222222222";
const HASH_NYAA: &str = "3333333333333333333333333333333333333333";
const HASH_LIME: &str = "4444444444444444444444444444444444444444";

#[derive(Clone, Default)]
struct ReplayState {
    registry_hits: Arc<AtomicUsize>,
    login_hits: Arc<AtomicUsize>,
    expire_next_private_search: Arc<AtomicBool>,
}

async fn spawn_replay_server() -> (String, ReplayState) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = ReplayState::default();

    let app = Router::new()
        .route("/knaben/v1", post(handle_knaben))
        .route("/tpb/q.php", get(handle_tpb_search))
        .route(
            "/tpb/precompiled/data_top100_recent.json",
            get(handle_tpb_feed),
        )
        .route("/lime/latest100", get(handle_lime_feed))
        .route("/lime/search/all/{query}/date/1/", get(handle_lime_search))
        .route(
            "/lime/Dune-Part-Two-2024-1080p-torrent-12345.html",
            get(handle_lime_details),
        )
        .route("/yts/api/v2/list_movies.json", get(handle_yts))
        .route("/nyaa/", get(handle_nyaa))
        .route("/subsplease/rss/", get(handle_subsplease_rss))
        .route("/subsplease/api/", get(handle_subsplease_api))
        .route("/registry/v12/synthetic.yml", get(handle_registry_404))
        .route("/registry/v11/synthetic.yml", get(handle_registry_v11))
        .route(
            "/private/login",
            get(handle_private_login_form).post(handle_private_login_post),
        )
        .route("/private/search", get(handle_private_search))
        .with_state(state.clone());

    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    (format!("http://{addr}"), state)
}

async fn handle_knaben(body: String) -> impl IntoResponse {
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    let title = match parsed.get("query").and_then(|v| v.as_str()) {
        Some("Dune") => "Dune.Part.Two.2024.1080p.BluRay.x264-GROUP",
        Some(_) => {
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json")],
                r#"{"hits":[]}"#.to_owned(),
            );
        }
        None => "Recent.Movie.2026.2160p.WEB-DL",
    };
    let json = format!(
        r#"{{"hits":[{{"id":"kn-1","title":"{title}","hash":"{HASH_KNABEN}","magnetUrl":"magnet:?xt=urn:btih:{HASH_KNABEN}&dn=Dune","link":null,"details":"https://knaben.org/details/1","bytes":6517612871,"liveSeeders":104,"livePeers":59,"date":"2026-12-19T15:35:00+00:00","category":"Movies / HD","categoryId":[3000000]}}]}}"#
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
}

async fn handle_tpb_search(Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    if q.get("q").map(String::as_str) == Some("emptyquery") {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            r#"[{"id":"0","name":"No results returned","info_hash":"0000000000000000000000000000000000000000","leechers":"0","seeders":"0","num_files":"0","size":"0","username":"","added":"0","status":"member","category":"0","imdb":""}]"#.to_owned(),
        );
    }
    if q.get("q").map(String::as_str) != Some("Secret World")
        || q.get("cat").map(String::as_str) != Some("208")
    {
        return (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"error":"unexpected query"}"#.to_owned(),
        );
    }
    let json = format!(
        r#"[{{"id":85400808,"info_hash":"{HASH_TPB}","category":208,"name":"Secret World of Sound Season 1 Complete 1080p x265-MVGroup","status":"vip","num_files":6,"size":2894069760,"seeders":88,"leechers":12,"username":"MVGroup","added":1797716878,"imdb":"tt1234567"}}]"#
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
}

async fn handle_tpb_feed() -> impl IntoResponse {
    let json = format!(
        r#"[{{"id":85400809,"info_hash":"{HASH_TPB}","category":207,"name":"Feed.Film.2026.1080p.WEB-DL-GRP","status":"vip","num_files":2,"size":4294967296,"seeders":45,"leechers":5,"username":"UploadOne","added":1797716878,"imdb":null}}]"#
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
}

const LIME_HTML: &str = r##"<html><body>
  <table class="table2"><tbody>
    <tr bgcolor="#F4F4F4">
      <td><div class="tt-name"><a href="/Dune-Part-Two-2024-1080p-torrent-12345.html">Dune Part Two 2024 1080p</a></div></td>
      <td>2 days ago - in Movies</td>
      <td>3.50 GB</td>
      <td class="tdseed">120</td>
      <td class="tdleech">14</td>
    </tr>
  </tbody></table>
</body></html>"##;

async fn handle_lime_feed() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html")],
        LIME_HTML,
    )
}

async fn handle_lime_search(Path(query): Path<String>) -> impl IntoResponse {
    if query != "Dune" {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html")],
            "<html><body><table class=\"table2\"><tbody></tbody></table></body></html>",
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html")],
        LIME_HTML,
    )
}

async fn handle_lime_details() -> impl IntoResponse {
    let html = format!(
        r#"<html><body>
          <a class="csprite_dltorrent" href="magnet:?xt=urn:btih:{HASH_LIME}&amp;dn=Dune+Part+Two">Magnet</a>
        </body></html>"#
    );
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], html)
}

async fn handle_yts(Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    if let Some(term) = q.get("query_term")
        && term != "tt37370906"
    {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"status":"ok","data":{"movie_count":0,"movies":[]}}"#.to_owned(),
        );
    }
    let json = format!(
        r#"{{
          "status": "ok",
          "data": {{
            "movie_count": 1,
            "movies": [{{
              "id": 80654,
              "url": "https://yts.pw/movies/wind-breaker-2025",
              "imdb_code": "tt37370906",
              "title": "Wind Breaker",
              "title_long": "Wind Breaker (2025)",
              "year": 2025,
              "torrents": [
                {{"url":"https://yts.pw/torrent/download/{HASH_YTS_1080}","hash":"{HASH_YTS_1080}","quality":"1080p","type":"web","video_codec":"x264","bit_depth":"8","audio_channels":"5.1","seeds":90,"peers":25,"size_bytes":2147483648,"date_uploaded_unix":1797716878}},
                {{"url":"https://yts.pw/torrent/download/{HASH_YTS_2160}","hash":"{HASH_YTS_2160}","quality":"2160p","type":"bluray","video_codec":"x265","bit_depth":"10","audio_channels":"5.1","seeds":40,"peers":10,"size_bytes":5368709120,"date_uploaded_unix":1797716878}}
              ]
            }}]
          }}
        }}"#
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
}

async fn handle_nyaa(Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    if let Some(term) = q.get("q")
        && term != "Frieren"
    {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html")],
            "<html><body><table><tbody></tbody></table></body></html>".to_owned(),
        );
    }
    let page = q.get("p").map(String::as_str).unwrap_or("1");
    let row = if page == "2" {
        format!(
            r#"<tr class="default">
              <td><a href="/?c=1_2">Anime</a></td>
              <td><a href="/view/2199195">[SubsPlease] Frieren - 01 (1080p) [ABCDEF12].mkv</a></td>
              <td><a href="magnet:?xt=urn:btih:{HASH_NYAA}&amp;dn=Frieren">M</a></td>
              <td>1.40 GiB</td>
              <td>2026-12-19 10:00</td>
              <td>310</td>
              <td>18</td>
              <td>5000</td>
            </tr>"#
        )
    } else {
        format!(
            r#"<tr class="success">
              <td><a href="/?c=1_2">Anime</a></td>
              <td><a href="/view/2199195">[SubsPlease] Frieren - 01 (1080p) [ABCDEF12].mkv</a></td>
              <td><a href="magnet:?xt=urn:btih:{HASH_NYAA}&amp;dn=Frieren">M</a></td>
              <td>1.40 GiB</td>
              <td>2026-12-19 10:00</td>
              <td>310</td>
              <td>18</td>
              <td>5000</td>
            </tr>"#
        )
    };
    let html = format!("<html><body><table><tbody>{row}</tbody></table></body></html>");
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], html)
}

async fn handle_subsplease_rss() -> impl IntoResponse {
    let xml = r#"<rss version="2.0" xmlns:subsplease="https://subsplease.org/rss">
      <channel>
        <title>SubsPlease RSS</title>
        <item>
          <title>[SubsPlease] Frieren - 12 (1080p) [88025262].mkv</title>
          <link>https://nyaa.si/view/2199195/torrent</link>
          <guid isPermaLink="false">N4DE3SFVSF2P4EEBUPBDHPOB7XEZ7COI</guid>
          <pubDate>Sat, 19 Dec 2026 10:01:40 +0000</pubDate>
          <category>Frieren - 1080</category>
          <subsplease:size>1.06 GiB</subsplease:size>
        </item>
      </channel>
    </rss>"#;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml")],
        xml,
    )
}

async fn handle_subsplease_api(Query(q): Query<HashMap<String, String>>) -> impl IntoResponse {
    if q.get("f").map(String::as_str) == Some("search")
        && q.get("s").map(String::as_str) != Some("Frieren")
    {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            "[]",
        );
    }
    let json = r#"{
      "Frieren - 12": {
        "show": "Frieren",
        "episode": "12",
        "release_date": "Sat, 19 Dec 2026 17:01:40 +0000",
        "downloads": [
          {"res": "1080", "magnet": "magnet:?xt=urn:btih:MOFY436ZVGW5T2PNLD5IRGOPFO66AFHO&dn=Frieren1080"}
        ]
      }
    }"#;
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json,
    )
}

async fn handle_registry_404(State(state): State<ReplayState>) -> impl IntoResponse {
    state.registry_hits.fetch_add(1, Ordering::SeqCst);
    StatusCode::NOT_FOUND
}

async fn handle_registry_v11(State(state): State<ReplayState>) -> impl IntoResponse {
    state.registry_hits.fetch_add(1, Ordering::SeqCst);
    let yaml = r#"
id: synthetic
name: Synthetic Tracker
links:
  - https://synthetic.invalid/
caps:
  categorymappings:
    - {id: 1, cat: Movies/HD}
  modes:
    search: [q]
search:
  paths:
    - path: /
  rows:
    selector: tr.item
  fields:
    title:
      selector: td.name
    category:
      text: 1
    magnet:
      selector: a.mag
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#;
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/yaml")], yaml)
}

async fn handle_private_login_form() -> impl IntoResponse {
    let html = r#"<html><body><form><input name="csrf" value="tok-42"/></form></body></html>"#;
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], html)
}

async fn handle_private_login_post(
    State(state): State<ReplayState>,
    body: String,
) -> impl IntoResponse {
    state.login_hits.fetch_add(1, Ordering::SeqCst);
    if !body.contains("csrf=tok-42") || !body.contains("user=alice") {
        return (
            StatusCode::OK,
            HeaderMap::new(),
            r#"<html><body><div class="login-error">Bad credentials</div></body></html>"#
                .to_owned(),
        );
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        header::SET_COOKIE,
        header::HeaderValue::from_static("sid=logged-in; Path=/"),
    );
    (
        StatusCode::OK,
        headers,
        "<html><body>OK</body></html>".to_owned(),
    )
}

async fn handle_private_search(
    State(state): State<ReplayState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if state
        .expire_next_private_search
        .swap(false, Ordering::SeqCst)
    {
        return (StatusCode::UNAUTHORIZED, "session expired".to_owned());
    }
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !cookie.contains("sid=logged-in") {
        return (StatusCode::UNAUTHORIZED, "unauthorized".to_owned());
    }
    let html = format!(
        r#"<html><body><table><tr class="row">
          <td class="title">Private.Movie.2026.1080p</td>
          <td><a class="mag" href="magnet:?xt=urn:btih:{HASH_YTS_1080}">mag</a></td>
          <td class="size">2 GiB</td>
          <td class="seed">10</td>
        </tr></table></body></html>"#
    );
    (StatusCode::OK, html)
}

#[tokio::test]
async fn all_six_target_indexers_search_and_feed_via_replay_fixtures() {
    let (base, _) = spawn_replay_server().await;

    let knaben = KnabenIndexer::new(KnabenConfig {
        api_url: format!("{base}/knaben/v1"),
        ..Default::default()
    })
    .unwrap();
    let knaben_search = knaben
        .search(&IndexerQuery {
            text: Some("Dune".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(knaben_search.len(), 1);
    assert_eq!(
        knaben_search[0].title,
        "Dune.Part.Two.2024.1080p.BluRay.x264-GROUP"
    );
    assert_eq!(knaben_search[0].info_hash.as_deref(), Some(HASH_KNABEN));
    assert_eq!(knaben_search[0].seeders, Some(104));
    assert_eq!(knaben_search[0].categories, vec![2000]);
    let knaben_feed = knaben.feed().await.unwrap();
    assert_eq!(knaben_feed[0].title, "Recent.Movie.2026.2160p.WEB-DL");

    let tpb_yaml = format!(
        r#"
id: thepiratebay
name: The Pirate Bay
links:
  - {base}/tpb/
caps:
  categorymappings:
    - {{id: 207, cat: Movies/HD}}
    - {{id: 208, cat: TV/HD}}
  modes:
    search: [q]
search:
  paths:
    - path: "{{{{ if .Keywords }}}}q.php?q={{{{ .Keywords }}}}&cat={{{{ join .Categories \",\" }}}}{{{{ else }}}}precompiled/data_top100_recent.json{{{{ end }}}}"
      response:
        type: json
  rows:
    selector: "$"
    count:
      selector: "$[0].id"
  fields:
    category:
      selector: category
    title:
      selector: name
      filters:
        - name: re_replace
          args: ["(?i)\\bSeason[\\s\\.]+(\\d)([\\s\\.]+Complete)?\\b", "S0$1"]
    infohash:
      selector: info_hash
    date:
      selector: added
    size:
      selector: size
    seeders:
      selector: seeders
    leechers:
      selector: leechers
"#
    );
    let tpb = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&tpb_yaml).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();
    let tpb_search = tpb
        .search(&IndexerQuery {
            text: Some("Secret World".to_owned()),
            categories: vec![5040],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(tpb_search.len(), 1);
    assert!(tpb_search[0].title.contains("S01"));
    assert_eq!(tpb_search[0].info_hash.as_deref(), Some(HASH_TPB));
    assert_eq!(tpb_search[0].categories, vec![5040]);
    assert!(
        tpb_search[0]
            .magnet_uri
            .as_deref()
            .unwrap()
            .starts_with("magnet:?xt=urn:btih:")
    );
    let tpb_empty = tpb
        .search(&IndexerQuery {
            text: Some("emptyquery".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(tpb_empty.is_empty());
    let tpb_feed = tpb.feed().await.unwrap();
    assert_eq!(tpb_feed.len(), 1);
    assert_eq!(tpb_feed[0].categories, vec![2040]);

    let lime_yaml = format!(
        r#"
id: limetorrents
name: LimeTorrents
links:
  - {base}/lime/
caps:
  categorymappings:
    - {{id: Movies, cat: Movies}}
    - {{id: Other, cat: Other}}
  modes:
    search: [q]
download:
  selectors:
    - selector: 'a.csprite_dltorrent[href*="magnet:"]'
      attribute: href
search:
  paths:
    - path: "{{{{ if .Keywords }}}}search/all/{{{{ .Keywords }}}}/date/1/{{{{ else }}}}latest100{{{{ end }}}}"
  rows:
    selector: .table2 > tbody > tr[bgcolor]
  fields:
    title:
      selector: div.tt-name > a[href^="/"]
      attribute: href
      filters:
        - name: regexp
          args: "/(.+?)-torrent-\\d+\\.html"
        - name: re_replace
          args: ["-", " "]
    category:
      selector: td:nth-child(2)
      optional: true
      default: Other
      filters:
        - name: regexp
          args: " in (.+?)[.]?$"
    download:
      selector: div.tt-name > a[href^="/"]
      attribute: href
    date:
      selector: td:nth-child(2)
      filters:
        - name: split
          args: ["-", 0]
        - name: timeago
    size:
      selector: td:nth-child(3)
    seeders:
      selector: .tdseed
    leechers:
      selector: .tdleech
"#
    );
    let lime = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&lime_yaml).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();
    let lime_feed = lime.feed().await.unwrap();
    assert_eq!(lime_feed.len(), 1);
    assert_eq!(lime_feed[0].title, "Dune Part Two 2024 1080p");
    assert_eq!(lime_feed[0].categories, vec![2000]);
    assert_eq!(lime_feed[0].seeders, Some(120));
    assert!(lime_feed[0].published_at.is_some());
    let details_url = format!("{base}/lime/Dune-Part-Two-2024-1080p-torrent-12345.html");
    let resolved_mag = lime.resolve_download_page(&details_url).await.unwrap();
    assert!(resolved_mag.as_deref().unwrap().contains(HASH_LIME));
    let lime_search = lime
        .search(&IndexerQuery {
            text: Some("Dune".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(lime_search.len(), 1);
    let lime_miss = lime
        .search(&IndexerQuery {
            text: Some("NotDune".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(lime_miss.is_empty());

    let yts_yaml = format!(
        r#"
id: yts
name: YTS
links:
  - {base}/yts/
caps:
  categorymappings:
    - {{id: 44, cat: Movies/HD}}
    - {{id: 46, cat: Movies/UHD}}
  modes:
    movie-search: [q, imdbid]
search:
  paths:
    - path: api/v2/list_movies.json
      response:
        type: json
  inputs:
    query_term: "{{{{ if .Query.IMDBID }}}}{{{{ .Query.IMDBID }}}}{{{{ else }}}}{{{{ .Keywords }}}}{{{{ end }}}}"
  rows:
    selector: data.movies
    attribute: torrents
    multiple: true
    missingAttributeEqualsNoResults: true
    count:
      selector: data.movie_count
  fields:
    _quality:
      selector: quality
    _type:
      selector: type
    _codec:
      selector: video_codec
    category:
      selector: quality
      case:
        "1080p": 44
        "2160p": 46
        "*": 44
    title:
      selector: ..title_long
      filters:
        - name: append
          args: " {{{{ .Result._quality }}}} {{{{ if eq .Result._type \"web\" }}}}WEBRip{{{{ else }}}}BRRip{{{{ end }}}} {{{{ .Result._codec }}}} -YTS"
    infohash:
      selector: hash
    download:
      selector: url
    size:
      selector: size_bytes
    date:
      selector: date_uploaded_unix
    seeders:
      selector: seeds
    leechers:
      selector: peers
"#
    );
    let yts = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&yts_yaml).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();
    let yts_search = yts
        .search(&IndexerQuery {
            imdb_id: Some("tt37370906".to_owned()),
            kind: Some(MediaKind::Movie),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(yts_search.len(), 2);
    assert_eq!(
        yts_search[0].title,
        "Wind Breaker (2025) 1080p WEBRip x264 -YTS"
    );
    assert_eq!(yts_search[0].categories, vec![2040]);
    assert_eq!(yts_search[0].info_hash.as_deref(), Some(HASH_YTS_1080));
    assert_eq!(
        yts_search[1].title,
        "Wind Breaker (2025) 2160p BRRip x265 -YTS"
    );
    assert_eq!(yts_search[1].categories, vec![2045]);
    let yts_wrong = yts
        .search(&IndexerQuery {
            imdb_id: Some("tt0000000".to_owned()),
            kind: Some(MediaKind::Movie),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(yts_wrong.is_empty());
    let yts_feed = yts.feed().await.unwrap();
    assert_eq!(yts_feed.len(), 2);

    let nyaa_yaml = format!(
        r#"
id: nyaasi
name: Nyaa.si
links:
  - {base}/
caps:
  categorymappings:
    - {{id: 1_2, cat: TV/Anime}}
  modes:
    search: [q]
search:
  paths:
    - path: /nyaa/
      inputs:
        q: "{{{{ .Keywords }}}}"
    - path: /nyaa/
      inputs:
        q: "{{{{ .Keywords }}}}"
        p: "2"
  rows:
    selector: tr.default,tr.success
  fields:
    category:
      selector: td:nth-child(1) a
      attribute: href
      filters:
        - name: split
          args: ["=", -1]
    title_default:
      selector: td:nth-child(2) a:last-of-type
    title_sub:
      selector: 'td:nth-child(2) a:contains("[SubsPlease]")'
      optional: true
      filters:
        - name: append
          args: " English"
    title:
      text: "{{{{ or (.Result.title_sub) (.Result.title_default) }}}}"
    magnet:
      selector: 'td:nth-child(3) a[href^="magnet:?"]'
      attribute: href
    size:
      selector: td:nth-child(4)
    date:
      selector: td:nth-child(5)
      filters:
        - name: append
          args: " +00:00"
        - name: dateparse
          args: "yyyy-MM-dd HH:mm zzz"
    seeders:
      selector: td:nth-child(6):not(:empty)
      optional: true
      default: 0
    leechers:
      selector: td:nth-child(7):not(:empty)
      optional: true
      default: 0
"#
    );
    let nyaa = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&nyaa_yaml).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();
    let nyaa_search = nyaa
        .search(&IndexerQuery {
            text: Some("Frieren".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(nyaa_search.len(), 1);
    assert!(nyaa_search[0].title.ends_with(" English"));
    assert_eq!(nyaa_search[0].categories, vec![5070]);
    assert_eq!(nyaa_search[0].seeders, Some(310));
    assert!(nyaa_search[0].published_at.is_some());
    let nyaa_miss = nyaa
        .search(&IndexerQuery {
            text: Some("WrongShow".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(nyaa_miss.is_empty());
    let nyaa_feed = nyaa.feed().await.unwrap();
    assert_eq!(nyaa_feed.len(), 1);

    let subsplease = SubsPleaseIndexer::new(SubsPleaseConfig {
        base_url: format!("{base}/subsplease"),
        ..Default::default()
    })
    .unwrap();
    let sp_feed = subsplease.feed().await.unwrap();
    assert_eq!(sp_feed.len(), 1);
    assert_eq!(
        sp_feed[0].info_hash.as_deref(),
        Some("n4de3sfvsf2p4eebupbdhpob7xez7coi")
    );
    assert!(
        sp_feed[0]
            .magnet_uri
            .as_deref()
            .unwrap()
            .starts_with("magnet:?xt=urn:btih:n4de3sfvsf2p4eebupbdhpob7xez7coi")
    );
    assert!(sp_feed[0].size_bytes.unwrap() > 1_000_000_000);
    assert_eq!(sp_feed[0].categories, vec![5070]);
    let sp_search = subsplease
        .search(&IndexerQuery {
            text: Some("Frieren".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(sp_search.len(), 1);
    assert_eq!(sp_search[0].title, "[SubsPlease] Frieren - 12 (1080p)");
    let sp_miss = subsplease
        .search(&IndexerQuery {
            text: Some("WrongAnime".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(sp_miss.is_empty());

    let sp_xml_cardigann = format!(
        r#"
id: subsplease-xml
name: SubsPlease XML
links:
  - {base}/subsplease/
caps:
  categorymappings:
    - {{id: anime, cat: TV/Anime}}
  modes:
    search: [q]
search:
  paths:
    - path: rss/?t
      response:
        type: xml
  rows:
    selector: item
  fields:
    title:
      selector: title
    category:
      text: anime
    infohash:
      selector: guid
    download:
      selector: link
    size:
      selector: subsplease:size
    date:
      selector: pubDate
    seeders:
      text: 1
"#
    );
    let sp_cardigann = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&sp_xml_cardigann).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();
    let sp_xml_releases = sp_cardigann.feed().await.unwrap();
    assert_eq!(sp_xml_releases.len(), 1);
    assert_eq!(sp_xml_releases[0].categories, vec![5070]);
    assert!(sp_xml_releases[0].size_bytes.unwrap() > 1_000_000_000);
}

#[tokio::test]
async fn cardigann_runtime_loader_falls_back_v12_to_v11_caches_atomically_and_evicts_corrupt() {
    let (base, state) = spawn_replay_server().await;
    let cache_dir = tempfile::tempdir().unwrap();

    let loader = DefinitionLoader::with_base_urls(
        vec![
            format!("{base}/registry/v12"),
            format!("{base}/registry/v11"),
        ],
        Some(cache_dir.path().to_path_buf()),
        Duration::from_secs(5),
    )
    .unwrap();

    let def1 = loader.load("synthetic").await.unwrap();
    assert_eq!(def1.id, "synthetic");
    assert_eq!(state.registry_hits.load(Ordering::SeqCst), 2);

    let def2 = loader.load("synthetic").await.unwrap();
    assert_eq!(def2.id, "synthetic");
    assert_eq!(state.registry_hits.load(Ordering::SeqCst), 2);

    std::fs::write(
        cache_dir.path().join("synthetic.yml"),
        "{{{{not: valid: yaml",
    )
    .unwrap();
    let def3 = loader.load("synthetic").await.unwrap();
    assert_eq!(def3.id, "synthetic");
    assert_eq!(state.registry_hits.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn cardigann_form_login_extracts_csrf_persists_session_and_reauthenticates_on_expiry() {
    let (base, state) = spawn_replay_server().await;
    let yaml = format!(
        r#"
id: private-mock
name: Private Mock
links:
  - {base}/private/
caps:
  categorymappings:
    - {{id: 1, cat: Movies}}
  modes:
    search: [q]
settings:
  - name: username
    type: text
    default: alice
login:
  method: form
  path: login
  submitpath: login
  selectorinputs:
    csrf:
      selector: 'input[name="csrf"]'
      attribute: value
  inputs:
    user: "{{{{ .Config.username }}}}"
  error:
    - selector: div.login-error
search:
  paths:
    - path: search
  rows:
    selector: tr.row
    filters:
      - name: andmatch
  fields:
    title:
      selector: td.title
    category:
      text: 1
    magnet:
      selector: a.mag
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#
    );

    let indexer = CardigannIndexer::new(
        CardigannDefinition::from_yaml_str(&yaml).unwrap(),
        CardigannOptions::default(),
    )
    .unwrap();

    let results = indexer
        .search(&IndexerQuery {
            text: Some("Private Movie".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(state.login_hits.load(Ordering::SeqCst), 1);

    let filtered_out = indexer
        .search(&IndexerQuery {
            text: Some("Unrelated Title".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(filtered_out.is_empty());
    assert_eq!(state.login_hits.load(Ordering::SeqCst), 1);

    state
        .expire_next_private_search
        .store(true, Ordering::SeqCst);
    let recovered = indexer
        .search(&IndexerQuery {
            text: Some("Private Movie".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(state.login_hits.load(Ordering::SeqCst), 2);

    let mut bad_opts = CardigannOptions::default();
    bad_opts
        .settings
        .insert("username".to_owned(), "mallory".to_owned());
    let bad_indexer =
        CardigannIndexer::new(CardigannDefinition::from_yaml_str(&yaml).unwrap(), bad_opts)
            .unwrap();
    let err = bad_indexer.feed().await.unwrap_err();
    assert!(matches!(err, ExtensionError::Unauthorized { .. }));
}
