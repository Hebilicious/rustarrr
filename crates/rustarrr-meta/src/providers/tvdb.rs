use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, MetadataMatch,
    MetadataQuery, MetadataSource, TitleMetadata,
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Mutex, RwLock};
use url::Url;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::{
    compute_aired_episode_count, dedup_strings, parse_date_ymd, parse_year_from_str, today_utc,
};
use crate::secret::SecretString;

pub const DEFAULT_TVDB_BASE_URL: &str = "https://api4.thetvdb.com/v4";
const TVDB_TOKEN_LIFETIME_DAYS: i64 = 25;
const MAX_EPISODE_PAGES: usize = 50;

#[derive(Clone, PartialEq, Eq)]
pub struct TvdbConfig {
    pub id: String,
    pub base_url: String,
    pub api_key: SecretString,
    pub pin: Option<SecretString>,
    pub timeout: Duration,
}

impl std::fmt::Debug for TvdbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TvdbConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("api_key", &self.api_key)
            .field("pin", &self.pin)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl TvdbConfig {
    pub fn new(api_key: impl Into<SecretString>) -> Self {
        Self {
            id: "tvdb".to_owned(),
            base_url: DEFAULT_TVDB_BASE_URL.to_owned(),
            api_key: api_key.into(),
            pin: None,
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_pin(mut self, pin: impl Into<SecretString>) -> Self {
        self.pin = Some(pin.into());
        self
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

#[derive(Debug, Clone)]
enum TvdbAuthState {
    Unauthenticated {
        generation: u64,
    },
    Authenticated {
        token: SecretString,
        expires_at: DateTime<Utc>,
        generation: u64,
    },
}

impl TvdbAuthState {
    fn generation(&self) -> u64 {
        match self {
            Self::Unauthenticated { generation } | Self::Authenticated { generation, .. } => {
                *generation
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct TvdbProvider {
    config: TvdbConfig,
    http: MetaHttpClient,
    auth: Arc<RwLock<TvdbAuthState>>,
    refresh_lock: Arc<Mutex<()>>,
}

impl TvdbProvider {
    pub fn new(config: TvdbConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self {
            config,
            http,
            auth: Arc::new(RwLock::new(TvdbAuthState::Unauthenticated {
                generation: 0,
            })),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }

    async fn login_locked(&self) -> Result<(SecretString, u64), ExtensionError> {
        let url = format!("{}/login", self.base_url());
        let body = match &self.config.pin {
            Some(pin) => json!({
                "apikey": self.config.api_key.expose(),
                "pin": pin.expose(),
            }),
            None => json!({
                "apikey": self.config.api_key.expose(),
            }),
        };
        let mut secrets = vec![self.config.api_key.expose()];
        if let Some(pin) = &self.config.pin {
            secrets.push(pin.expose());
        }
        let resp: TvdbEnvelope<TvdbLoginData> = self
            .http
            .post_json(&url, None, &body, &secrets, "tvdb-login")
            .await?;
        let token = SecretString::new(resp.data.token);
        let expires_at = Utc::now() + ChronoDuration::days(TVDB_TOKEN_LIFETIME_DAYS);
        let mut guard = self.auth.write().await;
        let next_gen = guard.generation().saturating_add(1);
        *guard = TvdbAuthState::Authenticated {
            token: token.clone(),
            expires_at,
            generation: next_gen,
        };
        Ok((token, next_gen))
    }

    async fn bearer_token(&self) -> Result<(SecretString, u64), ExtensionError> {
        {
            let guard = self.auth.read().await;
            if let TvdbAuthState::Authenticated {
                token,
                expires_at,
                generation,
            } = &*guard
                && *expires_at > Utc::now()
            {
                return Ok((token.clone(), *generation));
            }
        }
        let _refresh = self.refresh_lock.lock().await;
        {
            let guard = self.auth.read().await;
            if let TvdbAuthState::Authenticated {
                token,
                expires_at,
                generation,
            } = &*guard
                && *expires_at > Utc::now()
            {
                return Ok((token.clone(), *generation));
            }
        }
        self.login_locked().await
    }

    async fn refresh_after_unauthorized(
        &self,
        rejected_generation: u64,
    ) -> Result<(SecretString, u64), ExtensionError> {
        let _refresh = self.refresh_lock.lock().await;
        {
            let guard = self.auth.read().await;
            if let TvdbAuthState::Authenticated {
                token,
                expires_at,
                generation,
            } = &*guard
                && *generation > rejected_generation
                && *expires_at > Utc::now()
            {
                return Ok((token.clone(), *generation));
            }
        }
        {
            let mut guard = self.auth.write().await;
            if guard.generation() == rejected_generation {
                *guard = TvdbAuthState::Unauthenticated {
                    generation: rejected_generation,
                };
            }
        }
        self.login_locked().await
    }

    async fn get_authed_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, &str)],
        context: &str,
    ) -> Result<T, ExtensionError> {
        let mut token_and_gen = self.bearer_token().await?;
        for attempt in 0..2 {
            let (token, generation) = token_and_gen;
            let mut headers = HeaderMap::new();
            let header_val =
                HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                    ExtensionError::Internal {
                        message: "invalid tvdb bearer token".to_owned(),
                    }
                })?;
            headers.insert(AUTHORIZATION, header_val);

            let mut secrets = vec![self.config.api_key.expose(), token.expose()];
            if let Some(pin) = &self.config.pin {
                secrets.push(pin.expose());
            }

            match self
                .http
                .get_json(url, query, Some(&headers), &secrets, context)
                .await
            {
                Ok(parsed) => return Ok(parsed),
                Err(ExtensionError::Unauthorized { .. }) if attempt == 0 => {
                    token_and_gen = self.refresh_after_unauthorized(generation).await?;
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        Err(ExtensionError::Unauthorized {
            message: format!("tvdb authentication failed for {context}"),
        })
    }
}

fn validate_same_origin(base_url: &str, candidate: &str) -> Result<String, ExtensionError> {
    let base = Url::parse(base_url).map_err(|_| ExtensionError::InvalidInput {
        message: format!("invalid tvdb base url {}", redact_url(base_url)),
    })?;
    let resolved = base
        .join(candidate.trim())
        .map_err(|_| ExtensionError::Unavailable {
            message: "tvdb pagination url is malformed".to_owned(),
        })?;
    if !resolved.username().is_empty() || resolved.password().is_some() {
        return Err(ExtensionError::Unavailable {
            message: format!(
                "tvdb pagination url rejected: embedded credentials in {}",
                redact_url(resolved.as_str())
            ),
        });
    }
    if resolved.origin() != base.origin() {
        return Err(ExtensionError::Unavailable {
            message: format!(
                "tvdb pagination url rejected: cross-origin target {}",
                redact_url(resolved.as_str())
            ),
        });
    }
    Ok(resolved.to_string())
}

#[derive(Debug, Deserialize)]
struct TvdbEnvelope<T> {
    data: T,
    #[serde(default)]
    links: Option<TvdbLinks>,
}

#[derive(Debug, Deserialize)]
struct TvdbLinks {
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TvdbLoginData {
    token: String,
}

#[derive(Debug, Deserialize)]
struct TvdbSearchItem {
    tvdb_id: Option<String>,
    id: Option<String>,
    name: Option<String>,
    year: Option<String>,
    #[serde(rename = "type")]
    media_type: Option<String>,
    overview: Option<String>,
    remote_ids: Option<Vec<TvdbRemoteId>>,
}

#[derive(Debug, Deserialize)]
struct TvdbRemoteId {
    id: String,
    #[serde(alias = "sourceName")]
    source_name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbSeriesExtended {
    id: u64,
    name: String,
    first_aired: Option<String>,
    #[serde(default)]
    aliases: Vec<TvdbAlias>,
    #[serde(default)]
    remote_ids: Vec<TvdbRemoteId>,
}

#[derive(Debug, Deserialize)]
struct TvdbAlias {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbEpisodesData {
    #[serde(default)]
    episodes: Vec<TvdbEpisode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TvdbEpisode {
    season_number: u32,
    number: u32,
    absolute_number: Option<u32>,
    name: Option<String>,
    aired: Option<String>,
}

fn parse_tvdb_id(raw: Option<&str>) -> Option<u64> {
    let text = raw?.trim();
    if let Ok(n) = text.parse::<u64>() {
        return Some(n);
    }
    text.rsplit('-').next()?.parse::<u64>().ok()
}

fn extract_remote_ids(tvdb: Option<u64>, remotes: &[TvdbRemoteId]) -> ExternalIds {
    let mut ids = ExternalIds {
        tvdb,
        ..ExternalIds::default()
    };
    for remote in remotes {
        let source = remote
            .source_name
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let val = remote.id.trim();
        if val.is_empty() {
            continue;
        }
        if source.contains("imdb") || val.starts_with("tt") {
            ids.imdb = Some(val.to_owned());
        } else if source.contains("themoviedb") || source.contains("tmdb") {
            if let Ok(n) = val.parse::<u64>() {
                ids.tmdb = Some(n);
            }
        } else if source.contains("anidb") {
            if let Ok(n) = val.parse::<u64>() {
                ids.anidb = Some(n);
            }
        } else if source.contains("anilist") {
            if let Ok(n) = val.parse::<u64>() {
                ids.anilist = Some(n);
            }
        } else if (source.contains("myanimelist") || source == "mal")
            && let Ok(n) = val.parse::<u64>()
        {
            ids.mal = Some(n);
        }
    }
    ids
}

#[async_trait]
impl MetadataSource for TvdbProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        let url = format!("{}/search", self.base_url());
        let mut params = vec![("query", query.text.as_str())];
        match query.kind {
            Some(MediaKind::Movie) => params.push(("type", "movie")),
            Some(MediaKind::Series | MediaKind::Anime) => params.push(("type", "series")),
            None => {}
        }
        let year_str = query.year.map(|y| y.to_string());
        if let Some(ref y) = year_str {
            params.push(("year", y.as_str()));
        }

        let resp: TvdbEnvelope<Vec<TvdbSearchItem>> =
            self.get_authed_json(&url, &params, "tvdb-search").await?;

        let matches = resp
            .data
            .into_iter()
            .filter_map(|item| {
                let name = item.name?;
                let tvdb_id = parse_tvdb_id(item.tvdb_id.as_deref())
                    .or_else(|| parse_tvdb_id(item.id.as_deref()));
                let kind = match query.kind {
                    Some(k) => k,
                    None => match item.media_type.as_deref() {
                        Some("movie") => MediaKind::Movie,
                        _ => MediaKind::Series,
                    },
                };
                let external_ids =
                    extract_remote_ids(tvdb_id, item.remote_ids.as_deref().unwrap_or(&[]));
                let year = item
                    .year
                    .as_deref()
                    .and_then(|y| y.trim().parse::<u16>().ok());
                Some(MetadataMatch {
                    name,
                    kind,
                    year,
                    external_ids,
                    overview: item.overview,
                })
            })
            .collect();

        Ok(matches)
    }

    async fn fetch_title(
        &self,
        ids: &ExternalIds,
        kind: MediaKind,
    ) -> Result<TitleMetadata, ExtensionError> {
        let tvdb_id = ids.tvdb.ok_or_else(|| ExtensionError::InvalidInput {
            message: "tvdb fetch_title requires tvdb id".to_owned(),
        })?;

        if kind == MediaKind::Movie {
            let url = format!("{}/movies/{tvdb_id}/extended", self.base_url());
            let resp: TvdbEnvelope<TvdbSeriesExtended> =
                self.get_authed_json(&url, &[], "tvdb-movie").await?;
            let detail = resp.data;
            let aliases = dedup_strings(
                detail.aliases.into_iter().map(|a| a.name).collect(),
                &detail.name,
            );
            let external_ids = extract_remote_ids(Some(detail.id), &detail.remote_ids);
            return Ok(TitleMetadata {
                name: detail.name,
                kind: MediaKind::Movie,
                year: parse_year_from_str(detail.first_aired.as_deref()),
                aliases,
                external_ids,
                aired_episode_count: None,
                episodes: Vec::new(),
            });
        }

        let base = self.base_url();
        let series_url = format!("{base}/series/{tvdb_id}/extended");
        let series_resp: TvdbEnvelope<TvdbSeriesExtended> = self
            .get_authed_json(&series_url, &[], "tvdb-series")
            .await?;
        let detail = series_resp.data;

        let mut episodes = Vec::new();
        let mut next_url = Some(format!("{base}/series/{tvdb_id}/episodes/default"));
        for _ in 0..MAX_EPISODE_PAGES {
            let Some(page_url) = next_url.take() else {
                break;
            };
            let page: TvdbEnvelope<TvdbEpisodesData> = self
                .get_authed_json(&page_url, &[], "tvdb-episodes")
                .await?;
            for ep in page.data.episodes {
                episodes.push(EpisodeMetadata {
                    season_number: ep.season_number,
                    episode_number: ep.number,
                    absolute_number: ep.absolute_number,
                    name: ep.name,
                    air_date: parse_date_ymd(ep.aired.as_deref()),
                    canon_status: CanonStatus::Unknown,
                });
            }
            next_url = match page
                .links
                .and_then(|l| l.next)
                .filter(|s| !s.trim().is_empty())
            {
                Some(raw_next) => Some(validate_same_origin(&base, &raw_next)?),
                None => None,
            };
        }

        let aliases = dedup_strings(
            detail.aliases.into_iter().map(|a| a.name).collect(),
            &detail.name,
        );
        let aired_episode_count = compute_aired_episode_count(&episodes, today_utc());
        let external_ids = extract_remote_ids(Some(detail.id), &detail.remote_ids);

        Ok(TitleMetadata {
            name: detail.name,
            kind,
            year: parse_year_from_str(detail.first_aired.as_deref()),
            aliases,
            external_ids,
            aired_episode_count,
            episodes,
        })
    }
}
