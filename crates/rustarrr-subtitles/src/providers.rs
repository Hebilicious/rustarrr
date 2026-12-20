use std::fmt;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;
use flate2::read::GzDecoder;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT};
use reqwest::{Client, StatusCode};
use rustarrr_domain::{ExtensionError, SubtitleCandidate, SubtitleProvider, SubtitleQuery};
use serde::{Deserialize, Serialize};
use url::Url;
use zip::ZipArchive;

use crate::error::{SubtitleError, SubtitleResult};
use crate::guard::normalize_language_code;

const MAX_SAME_ORIGIN_REDIRECTS: usize = 3;
const MAX_SUBTITLE_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;
const OPENSUBTITLES_HASH_CHUNK: u64 = 65_536;

#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

pub(crate) fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_owned();
    }
    text.replace(secret, "[REDACTED]")
}

pub(crate) fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

pub(crate) fn parse_base_url(raw: &str, label: &str) -> Result<Url, ExtensionError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ExtensionError::InvalidInput {
            message: format!("{label} base_url must not be empty"),
        });
    }
    let normalized = if trimmed.ends_with('/') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/")
    };
    let parsed = Url::parse(&normalized).map_err(|err| ExtensionError::InvalidInput {
        message: format!("invalid {label} base_url: {err}"),
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ExtensionError::InvalidInput {
            message: format!("{label} base_url must use http or https with a host"),
        });
    }
    Ok(parsed)
}

pub(crate) fn build_same_origin_client(
    base_url: &Url,
    timeout: Duration,
    default_headers: HeaderMap,
) -> Result<Client, ExtensionError> {
    let origin = base_url.clone();
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_SAME_ORIGIN_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if !is_same_origin(&origin, attempt.url()) {
            return attempt.error("cross-origin redirect blocked");
        }
        attempt.follow()
    });

    Client::builder()
        .default_headers(default_headers)
        .timeout(timeout)
        .redirect(redirect_policy)
        .build()
        .map_err(|err| ExtensionError::Unavailable {
            message: format!("failed to build http client: {err}"),
        })
}

pub(crate) fn map_http_status(status: StatusCode, headers: &HeaderMap, op: &str) -> ExtensionError {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ExtensionError::Unauthorized {
            message: format!("{op} rejected with HTTP {}", status.as_u16()),
        },
        StatusCode::NOT_FOUND => ExtensionError::NotFound {
            message: format!("{op} returned HTTP 404"),
        },
        StatusCode::TOO_MANY_REQUESTS => {
            let retry_after_secs = headers
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok());
            ExtensionError::RateLimited {
                message: format!("{op} rate limited"),
                retry_after_secs,
            }
        }
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            ExtensionError::InvalidInput {
                message: format!("{op} rejected with HTTP {}", status.as_u16()),
            }
        }
        _ => ExtensionError::Unavailable {
            message: format!("{op} failed with HTTP {}", status.as_u16()),
        },
    }
}

pub(crate) fn resolve_same_origin_endpoint(
    base_url: &Url,
    relative: &str,
) -> Result<Url, ExtensionError> {
    let trimmed = relative.trim_start_matches('/');
    if trimmed.contains("://") || trimmed.starts_with("//") {
        return Err(ExtensionError::InvalidInput {
            message: "cross-origin path rejected".to_owned(),
        });
    }
    let joined = base_url
        .join(trimmed)
        .map_err(|err| ExtensionError::InvalidInput {
            message: format!("invalid endpoint path: {err}"),
        })?;
    if !is_same_origin(base_url, &joined) {
        return Err(ExtensionError::InvalidInput {
            message: "endpoint violates same-origin policy".to_owned(),
        });
    }
    Ok(joined)
}

pub fn compute_opensubtitles_hash(path: &Path) -> SubtitleResult<String> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    if size < OPENSUBTITLES_HASH_CHUNK {
        return Err(SubtitleError::InvalidInput(format!(
            "file `{}` smaller than 64 KiB OpenSubtitles hash window",
            path.display()
        )));
    }

    let mut hash = size;
    let mut buf = vec![0u8; OPENSUBTITLES_HASH_CHUNK as usize];
    file.read_exact(&mut buf)?;
    for &chunk in buf.as_chunks::<8>().0 {
        hash = hash.wrapping_add(u64::from_le_bytes(chunk));
    }
    file.seek(SeekFrom::Start(size - OPENSUBTITLES_HASH_CHUNK))?;
    file.read_exact(&mut buf)?;
    for &chunk in buf.as_chunks::<8>().0 {
        hash = hash.wrapping_add(u64::from_le_bytes(chunk));
    }
    Ok(format!("{hash:016x}"))
}

fn maybe_decompress_payload(bytes: &[u8]) -> Result<Vec<u8>, ExtensionError> {
    if bytes.len() > MAX_SUBTITLE_DOWNLOAD_BYTES {
        return Err(ExtensionError::Unavailable {
            message: "subtitle payload exceeded maximum allowed size".to_owned(),
        });
    }
    if bytes.starts_with(&[0x1F, 0x8B]) {
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::new();
        decoder
            .by_ref()
            .take((MAX_SUBTITLE_DOWNLOAD_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .map_err(|err| ExtensionError::Unavailable {
                message: format!("gzip subtitle decode failed: {err}"),
            })?;
        if out.len() > MAX_SUBTITLE_DOWNLOAD_BYTES {
            return Err(ExtensionError::Unavailable {
                message: "decompressed gzip subtitle exceeded maximum size".to_owned(),
            });
        }
        return Ok(out);
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let mut archive =
            ZipArchive::new(Cursor::new(bytes)).map_err(|err| ExtensionError::Unavailable {
                message: format!("zip subtitle archive open failed: {err}"),
            })?;
        let mut best_idx = None;
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|err| ExtensionError::Unavailable {
                    message: format!("zip entry read failed: {err}"),
                })?;
            if entry.is_dir() {
                continue;
            }
            let lower = entry
                .name()
                .map_err(|err| ExtensionError::Unavailable {
                    message: format!("zip entry name error: {err}"),
                })?
                .to_ascii_lowercase();
            if lower.ends_with(".srt") {
                best_idx = Some(i);
                break;
            }
            if best_idx.is_none()
                && (lower.ends_with(".vtt") || lower.ends_with(".ass") || lower.ends_with(".ssa"))
            {
                best_idx = Some(i);
            }
        }
        let Some(idx) = best_idx else {
            return Err(ExtensionError::NotFound {
                message: "zip archive contained no subtitle text file".to_owned(),
            });
        };
        let mut entry = archive
            .by_index(idx)
            .map_err(|err| ExtensionError::Unavailable {
                message: format!("zip entry reopen failed: {err}"),
            })?;
        let mut out = Vec::new();
        entry
            .by_ref()
            .take((MAX_SUBTITLE_DOWNLOAD_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .map_err(|err| ExtensionError::Unavailable {
                message: format!("zip subtitle extraction failed: {err}"),
            })?;
        if out.len() > MAX_SUBTITLE_DOWNLOAD_BYTES {
            return Err(ExtensionError::Unavailable {
                message: "extracted zip subtitle exceeded maximum size".to_owned(),
            });
        }
        return Ok(out);
    }
    Ok(bytes.to_vec())
}

fn host_matches_allowlist(url: &Url, origin: &Url, allowed_hosts: &[String]) -> bool {
    if is_same_origin(origin, url) {
        return true;
    }
    let scheme_ok = if origin.scheme() == "https" {
        url.scheme() == "https"
    } else {
        matches!(url.scheme(), "http" | "https")
    };
    if !scheme_ok {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let lower_host = host.to_ascii_lowercase();
    allowed_hosts.iter().any(|allowed| {
        let a = allowed.trim().to_ascii_lowercase();
        !a.is_empty() && (lower_host == a || lower_host.ends_with(&format!(".{a}")))
    })
}

fn build_download_client(
    origin: &Url,
    allowed_hosts: Vec<String>,
    timeout: Duration,
    default_headers: HeaderMap,
) -> Result<Client, ExtensionError> {
    let origin_clone = origin.clone();
    let redirect_policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_SAME_ORIGIN_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if !host_matches_allowlist(attempt.url(), &origin_clone, &allowed_hosts) {
            return attempt.error("redirect to disallowed download host blocked");
        }
        attempt.follow()
    });

    Client::builder()
        .default_headers(default_headers)
        .timeout(timeout)
        .redirect(redirect_policy)
        .build()
        .map_err(|err| ExtensionError::Unavailable {
            message: format!("failed to build download http client: {err}"),
        })
}

pub(crate) async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
    secret: &str,
) -> Result<Vec<u8>, ExtensionError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(ExtensionError::Unavailable {
            message: "subtitle response exceeded maximum allowed size".to_owned(),
        });
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|err| {
        let cleaned = redact_secret(&err.without_url().to_string(), secret);
        ExtensionError::Unavailable {
            message: format!("subtitle stream read failed: {cleaned}"),
        }
    })? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ExtensionError::Unavailable {
                message: "subtitle response exceeded maximum allowed size".to_owned(),
            });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct OpenSubtitlesConfig {
    pub id: String,
    pub base_url: String,
    pub api_key: SecretString,
    pub user_agent: String,
    pub allowed_download_hosts: Vec<String>,
    pub timeout: Duration,
}

impl OpenSubtitlesConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            id: "opensubtitles".to_owned(),
            base_url: base_url.into(),
            api_key: SecretString::new(api_key),
            user_agent: "rustarrr v0.1.0".to_owned(),
            allowed_download_hosts: vec![
                "opensubtitles.com".to_owned(),
                "opensubtitles.org".to_owned(),
            ],
            timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Clone)]
pub struct OpenSubtitlesProvider {
    id: String,
    base_url: Url,
    api_key: SecretString,
    allowed_download_hosts: Vec<String>,
    http: Client,
    download_http: Client,
}

impl fmt::Debug for OpenSubtitlesProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenSubtitlesProvider")
            .field("id", &self.id)
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &self.api_key)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct OsSearchResponse {
    #[serde(default)]
    data: Vec<OsSearchItem>,
}

#[derive(Debug, Deserialize)]
struct OsSearchItem {
    attributes: OsAttributes,
}

#[derive(Debug, Deserialize)]
struct OsAttributes {
    language: String,
    #[serde(default)]
    release: Option<String>,
    #[serde(default)]
    hearing_impaired: bool,
    #[serde(default)]
    moviehash_match: bool,
    #[serde(default)]
    download_count: i64,
    #[serde(default)]
    files: Vec<OsFileEntry>,
}

#[derive(Debug, Deserialize)]
struct OsFileEntry {
    file_id: u64,
}

#[derive(Debug, Serialize)]
struct OsDownloadRequest {
    file_id: u64,
}

#[derive(Debug, Deserialize)]
struct OsDownloadResponse {
    link: String,
}

impl OpenSubtitlesProvider {
    pub fn new(config: OpenSubtitlesConfig) -> Result<Self, ExtensionError> {
        if config.api_key.expose().trim().is_empty() {
            return Err(ExtensionError::Unauthorized {
                message: "opensubtitles api_key must not be empty".to_owned(),
            });
        }
        let base_url = parse_base_url(&config.base_url, "opensubtitles")?;
        let mut headers = HeaderMap::new();
        headers.insert(
            "Api-Key",
            HeaderValue::from_str(config.api_key.expose()).map_err(|_| {
                ExtensionError::InvalidInput {
                    message: "opensubtitles api_key contains invalid header characters".to_owned(),
                }
            })?,
        );
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&config.user_agent).map_err(|_| {
                ExtensionError::InvalidInput {
                    message: "opensubtitles user_agent contains invalid header characters"
                        .to_owned(),
                }
            })?,
        );
        let http = build_same_origin_client(&base_url, config.timeout, headers)?;
        let mut dl_headers = HeaderMap::new();
        dl_headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&config.user_agent).map_err(|_| {
                ExtensionError::InvalidInput {
                    message: "opensubtitles user_agent contains invalid header characters"
                        .to_owned(),
                }
            })?,
        );
        let download_http = build_download_client(
            &base_url,
            config.allowed_download_hosts.clone(),
            config.timeout,
            dl_headers,
        )?;
        Ok(Self {
            id: config.id,
            base_url,
            api_key: config.api_key,
            allowed_download_hosts: config.allowed_download_hosts,
            http,
            download_http,
        })
    }

    fn sanitize_error(&self, err: reqwest::Error) -> ExtensionError {
        let cleaned = redact_secret(&err.without_url().to_string(), self.api_key.expose());
        ExtensionError::Unavailable {
            message: format!("opensubtitles request failed: {cleaned}"),
        }
    }
}

#[async_trait]
impl SubtitleProvider for OpenSubtitlesProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn search(
        &self,
        query: &SubtitleQuery,
    ) -> Result<Vec<SubtitleCandidate>, ExtensionError> {
        let url = resolve_same_origin_endpoint(&self.base_url, "api/v1/subtitles")?;
        let mut params: Vec<(&str, String)> = Vec::new();
        if !query.languages.is_empty() {
            let langs: Vec<String> = query
                .languages
                .iter()
                .map(|l| normalize_language_code(l))
                .collect();
            params.push(("languages", langs.join(",")));
        }
        if let Some(ref imdb) = query.external_ids.imdb {
            params.push(("imdb_id", imdb.trim_start_matches("tt").to_owned()));
        } else if let Some(tmdb) = query.external_ids.tmdb {
            params.push(("tmdb_id", tmdb.to_string()));
        } else {
            params.push(("query", query.title.clone()));
        }
        if let Some(season) = query.season {
            params.push(("season_number", season.to_string()));
        }
        if let Some(episode) = query.episode {
            params.push(("episode_number", episode.to_string()));
        }
        if let Some(ref hash) = query.file_hash {
            params.push(("moviehash", hash.clone()));
        }

        let resp = self
            .http
            .get(url)
            .query(&params)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;
        if !resp.status().is_success() {
            return Err(map_http_status(
                resp.status(),
                resp.headers(),
                "opensubtitles search",
            ));
        }

        let raw_body =
            read_bounded_body(resp, MAX_SUBTITLE_DOWNLOAD_BYTES, self.api_key.expose()).await?;
        let payload: OsSearchResponse =
            serde_json::from_slice(&raw_body).map_err(|err| ExtensionError::Unavailable {
                message: format!("opensubtitles search decode failed: {err}"),
            })?;
        let mut candidates = Vec::new();
        for item in payload.data {
            let Some(file) = item.attributes.files.first() else {
                continue;
            };
            let base_score = if item.attributes.moviehash_match {
                100
            } else {
                50
            };
            let popularity_bonus = (item.attributes.download_count.clamp(0, 10_000) / 500) as i32;
            let hi_penalty = if item.attributes.hearing_impaired {
                5
            } else {
                0
            };
            candidates.push(SubtitleCandidate {
                id: file.file_id.to_string(),
                provider: self.id.clone(),
                language: normalize_language_code(&item.attributes.language),
                release_name: item.attributes.release,
                hearing_impaired: item.attributes.hearing_impaired,
                hash_matched: item.attributes.moviehash_match,
                score: base_score + popularity_bonus - hi_penalty,
            });
        }
        candidates.sort_by_key(|a| std::cmp::Reverse(a.score));
        Ok(candidates)
    }

    async fn download(&self, candidate_id: &str) -> Result<Vec<u8>, ExtensionError> {
        let file_id =
            candidate_id
                .trim()
                .parse::<u64>()
                .map_err(|_| ExtensionError::InvalidInput {
                    message: format!("invalid opensubtitles file_id `{candidate_id}`"),
                })?;
        let url = resolve_same_origin_endpoint(&self.base_url, "api/v1/download")?;
        let resp = self
            .http
            .post(url)
            .json(&OsDownloadRequest { file_id })
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;
        if !resp.status().is_success() {
            return Err(map_http_status(
                resp.status(),
                resp.headers(),
                "opensubtitles download ticket",
            ));
        }
        let raw_ticket =
            read_bounded_body(resp, MAX_SUBTITLE_DOWNLOAD_BYTES, self.api_key.expose()).await?;
        let ticket: OsDownloadResponse =
            serde_json::from_slice(&raw_ticket).map_err(|err| ExtensionError::Unavailable {
                message: format!("opensubtitles download ticket decode failed: {err}"),
            })?;
        let download_url =
            Url::parse(&ticket.link).map_err(|err| ExtensionError::InvalidInput {
                message: format!("invalid opensubtitles download link: {err}"),
            })?;
        if !host_matches_allowlist(&download_url, &self.base_url, &self.allowed_download_hosts) {
            return Err(ExtensionError::Unavailable {
                message: "opensubtitles download link violates allowed download hosts".to_owned(),
            });
        }

        let dl_resp = self
            .download_http
            .get(download_url)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;
        if !dl_resp.status().is_success() {
            return Err(map_http_status(
                dl_resp.status(),
                dl_resp.headers(),
                "opensubtitles download payload",
            ));
        }
        let bytes =
            read_bounded_body(dl_resp, MAX_SUBTITLE_DOWNLOAD_BYTES, self.api_key.expose()).await?;
        maybe_decompress_payload(&bytes)
    }
}

#[derive(Debug, Clone)]
pub struct SubdlConfig {
    pub id: String,
    pub base_url: String,
    pub download_base_url: String,
    pub api_key: SecretString,
    pub timeout: Duration,
}

impl SubdlConfig {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let base = base_url.into();
        let download_base_url = if let Ok(parsed) = Url::parse(&base)
            && parsed.host_str() == Some("api.subdl.com")
        {
            "https://dl.subdl.com".to_owned()
        } else {
            base.clone()
        };
        Self {
            id: "subdl".to_owned(),
            download_base_url,
            base_url: base,
            api_key: SecretString::new(api_key),
            timeout: Duration::from_secs(15),
        }
    }
}

#[derive(Clone)]
pub struct SubdlProvider {
    id: String,
    base_url: Url,
    download_base_url: Url,
    api_key: SecretString,
    http: Client,
    download_http: Client,
}

impl fmt::Debug for SubdlProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubdlProvider")
            .field("id", &self.id)
            .field("base_url", &self.base_url.as_str())
            .field("api_key", &self.api_key)
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct SubdlSearchResponse {
    #[serde(default)]
    subtitles: Vec<SubdlSubtitleEntry>,
}

#[derive(Debug, Deserialize)]
struct SubdlSubtitleEntry {
    url: String,
    #[serde(default)]
    lang: String,
    #[serde(default)]
    release_name: Option<String>,
    #[serde(default)]
    hi: bool,
}

impl SubdlProvider {
    pub fn new(config: SubdlConfig) -> Result<Self, ExtensionError> {
        if config.api_key.expose().trim().is_empty() {
            return Err(ExtensionError::Unauthorized {
                message: "subdl api_key must not be empty".to_owned(),
            });
        }
        let base_url = parse_base_url(&config.base_url, "subdl")?;
        let download_base_url = parse_base_url(&config.download_base_url, "subdl download")?;
        let http = build_same_origin_client(&base_url, config.timeout, HeaderMap::new())?;
        let download_http =
            build_same_origin_client(&download_base_url, config.timeout, HeaderMap::new())?;
        Ok(Self {
            id: config.id,
            base_url,
            download_base_url,
            api_key: config.api_key,
            http,
            download_http,
        })
    }

    fn sanitize_error(&self, err: reqwest::Error) -> ExtensionError {
        let cleaned = redact_secret(&err.without_url().to_string(), self.api_key.expose());
        ExtensionError::Unavailable {
            message: format!("subdl request failed: {cleaned}"),
        }
    }
}

#[async_trait]
impl SubtitleProvider for SubdlProvider {
    fn id(&self) -> &str {
        &self.id
    }

    async fn search(
        &self,
        query: &SubtitleQuery,
    ) -> Result<Vec<SubtitleCandidate>, ExtensionError> {
        let url = resolve_same_origin_endpoint(&self.base_url, "api/v1/subtitles")?;
        let mut params: Vec<(&str, String)> = vec![("api_key", self.api_key.expose().to_owned())];
        if !query.languages.is_empty() {
            let langs: Vec<String> = query
                .languages
                .iter()
                .map(|l| normalize_language_code(l).to_ascii_uppercase())
                .collect();
            params.push(("languages", langs.join(",")));
        }
        if let Some(ref imdb) = query.external_ids.imdb {
            params.push(("imdb_id", imdb.clone()));
        } else if let Some(tmdb) = query.external_ids.tmdb {
            params.push(("tmdb_id", tmdb.to_string()));
        } else {
            params.push(("film_name", query.title.clone()));
        }
        if let Some(season) = query.season {
            params.push(("season_number", season.to_string()));
        }
        if let Some(episode) = query.episode {
            params.push(("episode_number", episode.to_string()));
        }

        let resp = self
            .http
            .get(url)
            .query(&params)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;
        if !resp.status().is_success() {
            return Err(map_http_status(
                resp.status(),
                resp.headers(),
                "subdl search",
            ));
        }

        let raw_body =
            read_bounded_body(resp, MAX_SUBTITLE_DOWNLOAD_BYTES, self.api_key.expose()).await?;
        let payload: SubdlSearchResponse =
            serde_json::from_slice(&raw_body).map_err(|err| ExtensionError::Unavailable {
                message: format!("subdl search decode failed: {err}"),
            })?;
        let mut candidates = Vec::new();
        for item in payload.subtitles {
            let clean_path = item.url.trim();
            if clean_path.is_empty() || clean_path.contains("://") || clean_path.starts_with("//") {
                continue;
            }
            candidates.push(SubtitleCandidate {
                id: clean_path.to_owned(),
                provider: self.id.clone(),
                language: normalize_language_code(&item.lang),
                release_name: item.release_name,
                hearing_impaired: item.hi,
                hash_matched: false,
                score: if item.hi { 45 } else { 55 },
            });
        }
        candidates.sort_by_key(|a| std::cmp::Reverse(a.score));
        Ok(candidates)
    }

    async fn download(&self, candidate_id: &str) -> Result<Vec<u8>, ExtensionError> {
        let rel = candidate_id.trim();
        if rel.is_empty() || rel.contains("..") || rel.contains('\\') {
            return Err(ExtensionError::InvalidInput {
                message: "invalid subdl candidate path".to_owned(),
            });
        }
        let trimmed = rel.trim_start_matches('/');
        let path = if trimmed.starts_with("subtitle/") {
            trimmed.to_owned()
        } else {
            format!("subtitle/{trimmed}")
        };
        let url = resolve_same_origin_endpoint(&self.download_base_url, &path)?;
        let resp = self
            .download_http
            .get(url)
            .send()
            .await
            .map_err(|err| self.sanitize_error(err))?;
        if !resp.status().is_success() {
            return Err(map_http_status(
                resp.status(),
                resp.headers(),
                "subdl download",
            ));
        }
        let bytes =
            read_bounded_body(resp, MAX_SUBTITLE_DOWNLOAD_BYTES, self.api_key.expose()).await?;
        maybe_decompress_payload(&bytes)
    }
}
