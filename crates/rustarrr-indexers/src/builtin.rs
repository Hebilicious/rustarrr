use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use indexmap::IndexMap;
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use rustarrr_domain::{ExtensionError, Indexer, IndexerQuery, IndexerRelease};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::http::{
    HttpClient, HttpResponse, check_http_status, extract_infohash_from_magnet,
    magnet_from_infohash, parse_flexible_date,
};
use crate::solver::{FlareSolverrClient, is_cloudflare_challenge};
use crate::torznab::parse_torznab_rss;

pub const DEFAULT_KNABEN_API_URL: &str = "https://api.knaben.org/v1";
pub const DEFAULT_SUBSPLEASE_BASE_URL: &str = "https://subsplease.org";

#[derive(Debug, Clone)]
pub struct KnabenConfig {
    pub id: String,
    pub api_url: String,
    pub solver_url: Option<String>,
    pub timeout: Duration,
}

impl Default for KnabenConfig {
    fn default() -> Self {
        Self {
            id: "knaben".to_owned(),
            api_url: DEFAULT_KNABEN_API_URL.to_owned(),
            solver_url: None,
            timeout: Duration::from_secs(15),
        }
    }
}

pub struct KnabenIndexer {
    config: KnabenConfig,
    http: HttpClient,
    solver: Option<FlareSolverrClient>,
}

#[derive(Serialize)]
struct KnabenRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    search_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    search_field: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query: Option<&'a str>,
    order_by: &'a str,
    order_direction: &'a str,
    from: u32,
    size: u32,
    hide_unsafe: bool,
    hide_xxx: bool,
}

#[derive(Deserialize)]
struct KnabenResponse {
    #[serde(default)]
    hits: Vec<KnabenHit>,
}

#[derive(Deserialize)]
struct KnabenHit {
    id: Option<String>,
    title: Option<String>,
    hash: Option<String>,
    #[serde(rename = "magnetUrl")]
    magnet_url: Option<String>,
    link: Option<String>,
    details: Option<String>,
    bytes: Option<u64>,
    seeders: Option<u32>,
    peers: Option<u32>,
    #[serde(rename = "liveSeeders")]
    live_seeders: Option<u32>,
    #[serde(rename = "livePeers")]
    live_peers: Option<u32>,
    date: Option<String>,
    #[serde(default, rename = "categoryId")]
    category_id: Vec<u64>,
}

impl KnabenIndexer {
    pub fn new(config: KnabenConfig) -> Result<Self, ExtensionError> {
        let http = HttpClient::new(config.timeout)?;
        let solver = config
            .solver_url
            .clone()
            .map(|url| FlareSolverrClient::new(url, http.clone()));
        Ok(Self {
            config,
            http,
            solver,
        })
    }

    async fn post_query(
        &self,
        req: &KnabenRequest<'_>,
    ) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let body = serde_json::to_string(req).map_err(|e| ExtensionError::Internal {
            message: format!("knaben request serialize failed: {e}"),
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        let resp = match &self.solver {
            Some(solver) => {
                solver
                    .fetch(
                        Method::POST,
                        &self.config.api_url,
                        Some(&headers),
                        Some(body),
                        true,
                    )
                    .await?
            }
            None => {
                let r = self
                    .http
                    .request(
                        Method::POST,
                        &self.config.api_url,
                        Some(&headers),
                        Some(body),
                        true,
                    )
                    .await?;
                if is_cloudflare_challenge(r.status, &r.headers, &r.body) {
                    return Err(ExtensionError::Unavailable {
                        message: "cloudflare challenge (no solver configured)".to_owned(),
                    });
                }
                r
            }
        };
        check_http_status(&resp, &self.config.id)?;
        parse_knaben_response(&resp.body, &self.config.id)
    }
}

#[async_trait]
impl Indexer for KnabenIndexer {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &IndexerQuery) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let q = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let size = query.limit.unwrap_or(50).clamp(1, 300);
        let req = KnabenRequest {
            search_type: q.map(|_| "100%"),
            search_field: q.map(|_| "title"),
            query: q,
            order_by: if q.is_some() { "seeders" } else { "date" },
            order_direction: "desc",
            from: 0,
            size,
            hide_unsafe: true,
            hide_xxx: true,
        };
        self.post_query(&req).await
    }

    async fn feed(&self) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let req = KnabenRequest {
            search_type: None,
            search_field: None,
            query: None,
            order_by: "date",
            order_direction: "desc",
            from: 0,
            size: 50,
            hide_unsafe: true,
            hide_xxx: true,
        };
        self.post_query(&req).await
    }

    async fn test(&self) -> Result<(), ExtensionError> {
        let req = KnabenRequest {
            search_type: None,
            search_field: None,
            query: None,
            order_by: "date",
            order_direction: "desc",
            from: 0,
            size: 1,
            hide_unsafe: true,
            hide_xxx: true,
        };
        let _ = self.post_query(&req).await?;
        Ok(())
    }
}

pub fn parse_knaben_response(
    body: &str,
    indexer_id: &str,
) -> Result<Vec<IndexerRelease>, ExtensionError> {
    let parsed: KnabenResponse =
        serde_json::from_str(body).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid knaben json: {e}"),
        })?;
    let now = Utc::now();

    let mut releases = Vec::with_capacity(parsed.hits.len());
    for hit in parsed.hits {
        let Some(title) = hit.title.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let info_hash = hit
            .hash
            .as_deref()
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_ascii_lowercase)
            .or_else(|| {
                hit.magnet_url
                    .as_deref()
                    .and_then(extract_infohash_from_magnet)
            });
        let magnet_uri = hit.magnet_url.filter(|m| !m.trim().is_empty()).or_else(|| {
            info_hash
                .as_deref()
                .map(|h| magnet_from_infohash(h, Some(&title)))
        });
        let published_at = hit
            .date
            .as_deref()
            .and_then(|d| parse_flexible_date(d, now));
        let seeders = hit.live_seeders.or(hit.seeders);
        let leechers = hit.live_peers.or(hit.peers);
        let categories = map_knaben_categories(&hit.category_id);
        let guid = hit
            .id
            .or(hit.details)
            .or_else(|| info_hash.clone())
            .unwrap_or_else(|| title.clone());

        releases.push(IndexerRelease {
            guid,
            indexer_id: indexer_id.to_owned(),
            title,
            download_url: hit.link.filter(|l| !l.trim().is_empty()),
            magnet_uri,
            info_hash,
            size_bytes: hit.bytes,
            seeders,
            leechers,
            published_at,
            categories,
        });
    }

    Ok(releases)
}

fn map_knaben_categories(ids: &[u64]) -> Vec<u32> {
    let mut out = Vec::new();
    for id in ids {
        let mapped = match id / 1_000_000 {
            1 => 3000,
            2 => 5000,
            3 => 2000,
            4 => 4000,
            5 => 6000,
            6 => 5070,
            7 => 7000,
            _ => 8000,
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct SubsPleaseConfig {
    pub id: String,
    pub base_url: String,
    pub solver_url: Option<String>,
    pub timeout: Duration,
}

impl Default for SubsPleaseConfig {
    fn default() -> Self {
        Self {
            id: "subsplease".to_owned(),
            base_url: DEFAULT_SUBSPLEASE_BASE_URL.to_owned(),
            solver_url: None,
            timeout: Duration::from_secs(15),
        }
    }
}

pub struct SubsPleaseIndexer {
    config: SubsPleaseConfig,
    http: HttpClient,
    solver: Option<FlareSolverrClient>,
}

#[derive(Deserialize)]
struct SubsPleaseEntry {
    show: String,
    episode: String,
    release_date: Option<String>,
    #[serde(default)]
    downloads: Vec<SubsPleaseDownload>,
}

#[derive(Deserialize)]
struct SubsPleaseDownload {
    res: String,
    magnet: Option<String>,
    torrent: Option<String>,
}

impl SubsPleaseIndexer {
    pub fn new(config: SubsPleaseConfig) -> Result<Self, ExtensionError> {
        let http = HttpClient::new(config.timeout)?;
        let solver = config
            .solver_url
            .clone()
            .map(|url| FlareSolverrClient::new(url, http.clone()));
        Ok(Self {
            config,
            http,
            solver,
        })
    }

    async fn get(&self, url: &str) -> Result<HttpResponse, ExtensionError> {
        let resp = match &self.solver {
            Some(solver) => solver.fetch(Method::GET, url, None, None, true).await?,
            None => {
                let r = self
                    .http
                    .request(Method::GET, url, None, None, true)
                    .await?;
                if is_cloudflare_challenge(r.status, &r.headers, &r.body) {
                    return Err(ExtensionError::Unavailable {
                        message: "cloudflare challenge (no solver configured)".to_owned(),
                    });
                }
                r
            }
        };
        check_http_status(&resp, &self.config.id)?;
        Ok(resp)
    }
}

#[async_trait]
impl Indexer for SubsPleaseIndexer {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &IndexerQuery) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let base = self.config.base_url.trim_end_matches('/');
        let q = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut url =
            Url::parse(&format!("{base}/api/")).map_err(|e| ExtensionError::InvalidInput {
                message: format!("invalid subsplease base_url: {e}"),
            })?;
        {
            let mut pairs = url.query_pairs_mut();
            if let Some(term) = q {
                pairs.append_pair("f", "search");
                pairs.append_pair("tz", "UTC");
                pairs.append_pair("s", term);
            } else {
                pairs.append_pair("f", "latest");
                pairs.append_pair("tz", "UTC");
            }
        }
        let resp = self.get(url.as_str()).await?;
        let mut releases = parse_subsplease_api(&resp.body, &self.config.id)?;
        if let Some(limit) = query.limit {
            releases.truncate(limit as usize);
        }
        Ok(releases)
    }

    async fn feed(&self) -> Result<Vec<IndexerRelease>, ExtensionError> {
        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{base}/rss/?t");
        let resp = self.get(&url).await?;
        let mut releases = parse_torznab_rss(&resp.body, &self.config.id)?;
        for r in &mut releases {
            if !r.categories.contains(&5070) {
                r.categories.push(5070);
            }
        }
        Ok(releases)
    }

    async fn test(&self) -> Result<(), ExtensionError> {
        let _ = self.feed().await?;
        Ok(())
    }
}

pub fn parse_subsplease_api(
    body: &str,
    indexer_id: &str,
) -> Result<Vec<IndexerRelease>, ExtensionError> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed == "[]" || trimmed == "{}" {
        return Ok(Vec::new());
    }
    let map: IndexMap<String, SubsPleaseEntry> =
        serde_json::from_str(trimmed).map_err(|e| ExtensionError::InvalidInput {
            message: format!("invalid subsplease json: {e}"),
        })?;
    let now = Utc::now();
    let mut releases = Vec::new();

    for (_key, entry) in map {
        let published_at = entry
            .release_date
            .as_deref()
            .and_then(|d| parse_flexible_date(d, now));
        for dl in entry.downloads {
            let title = format!(
                "[SubsPlease] {} - {} ({}p)",
                entry.show.trim(),
                entry.episode.trim(),
                dl.res.trim()
            );
            let info_hash = dl.magnet.as_deref().and_then(extract_infohash_from_magnet);
            let guid = info_hash
                .clone()
                .or_else(|| dl.torrent.clone())
                .unwrap_or_else(|| title.clone());
            releases.push(IndexerRelease {
                guid,
                indexer_id: indexer_id.to_owned(),
                title,
                download_url: dl.torrent,
                magnet_uri: dl.magnet,
                info_hash,
                size_bytes: None,
                seeders: None,
                leechers: None,
                published_at,
                categories: vec![5070],
            });
        }
    }

    Ok(releases)
}
