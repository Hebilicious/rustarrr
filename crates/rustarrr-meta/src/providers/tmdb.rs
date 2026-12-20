use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, MetadataMatch,
    MetadataQuery, MetadataSource, TitleMetadata,
};
use serde::Deserialize;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::{
    compute_aired_episode_count, dedup_strings, parse_date_ymd, parse_year_from_str, today_utc,
};
use crate::secret::SecretString;

pub const DEFAULT_TMDB_BASE_URL: &str = "https://api.themoviedb.org/3";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmdbAuth {
    ApiKey(SecretString),
    BearerToken(SecretString),
}

#[derive(Clone, PartialEq, Eq)]
pub struct TmdbConfig {
    pub id: String,
    pub base_url: String,
    pub auth: TmdbAuth,
    pub language: String,
    pub timeout: Duration,
}

impl std::fmt::Debug for TmdbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TmdbConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("auth", &self.auth)
            .field("language", &self.language)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl TmdbConfig {
    pub fn with_api_key(api_key: impl Into<SecretString>) -> Self {
        Self {
            id: "tmdb".to_owned(),
            base_url: DEFAULT_TMDB_BASE_URL.to_owned(),
            auth: TmdbAuth::ApiKey(api_key.into()),
            language: "en-US".to_owned(),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_bearer_token(token: impl Into<SecretString>) -> Self {
        Self {
            id: "tmdb".to_owned(),
            base_url: DEFAULT_TMDB_BASE_URL.to_owned(),
            auth: TmdbAuth::BearerToken(token.into()),
            language: "en-US".to_owned(),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

#[derive(Debug, Clone)]
pub struct TmdbProvider {
    config: TmdbConfig,
    http: MetaHttpClient,
}

struct TmdbAuthParts<'a> {
    query: Option<(&'static str, &'a str)>,
    headers: HeaderMap,
    secret: &'a str,
}

impl TmdbProvider {
    pub fn new(config: TmdbConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }

    fn auth_parts(&self) -> Result<TmdbAuthParts<'_>, ExtensionError> {
        let mut headers = HeaderMap::new();
        match &self.config.auth {
            TmdbAuth::ApiKey(key) => Ok(TmdbAuthParts {
                query: Some(("api_key", key.expose())),
                headers,
                secret: key.expose(),
            }),
            TmdbAuth::BearerToken(token) => {
                let value =
                    HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                        ExtensionError::InvalidInput {
                            message: "invalid tmdb bearer token header".to_owned(),
                        }
                    })?;
                headers.insert(AUTHORIZATION, value);
                Ok(TmdbAuthParts {
                    query: None,
                    headers,
                    secret: token.expose(),
                })
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct TmdbSearchResponse {
    #[serde(default)]
    results: Vec<TmdbSearchItem>,
}

#[derive(Debug, Deserialize)]
struct TmdbSearchItem {
    id: u64,
    media_type: Option<String>,
    title: Option<String>,
    name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    overview: Option<String>,
    #[serde(default)]
    genre_ids: Vec<u32>,
}

#[derive(Debug, Deserialize)]
struct TmdbExternalIds {
    imdb_id: Option<String>,
    tvdb_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct TmdbAltTitle {
    title: String,
}

#[derive(Debug, Deserialize)]
struct TmdbMovieAltTitles {
    #[serde(default)]
    titles: Vec<TmdbAltTitle>,
}

#[derive(Debug, Deserialize)]
struct TmdbTvAltTitles {
    #[serde(default)]
    results: Vec<TmdbAltTitle>,
}

#[derive(Debug, Deserialize)]
struct TmdbMovieDetail {
    id: u64,
    title: String,
    original_title: Option<String>,
    release_date: Option<String>,
    imdb_id: Option<String>,
    external_ids: Option<TmdbExternalIds>,
    alternative_titles: Option<TmdbMovieAltTitles>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeasonSummary {
    season_number: u32,
}

#[derive(Debug, Deserialize)]
struct TmdbTvDetail {
    id: u64,
    name: String,
    original_name: Option<String>,
    first_air_date: Option<String>,
    external_ids: Option<TmdbExternalIds>,
    alternative_titles: Option<TmdbTvAltTitles>,
    #[serde(default)]
    seasons: Vec<TmdbSeasonSummary>,
}

#[derive(Debug, Deserialize)]
struct TmdbSeasonDetail {
    #[serde(default)]
    episodes: Vec<TmdbEpisode>,
}

#[derive(Debug, Deserialize)]
struct TmdbEpisode {
    season_number: u32,
    episode_number: u32,
    name: Option<String>,
    air_date: Option<String>,
}

#[async_trait]
impl MetadataSource for TmdbProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        let endpoint = match query.kind {
            Some(MediaKind::Movie) => "search/movie",
            Some(MediaKind::Series | MediaKind::Anime) => "search/tv",
            None => "search/multi",
        };
        let url = format!("{}/{endpoint}", self.base_url());
        let auth = self.auth_parts()?;
        let (auth_q, headers, secret) = (auth.query, auth.headers, auth.secret);
        let year_str = query.year.map(|y| y.to_string());

        let mut params: Vec<(&str, &str)> = vec![
            ("query", query.text.as_str()),
            ("language", self.config.language.as_str()),
        ];
        if let Some(pair) = auth_q {
            params.push(pair);
        }
        if let Some(ref y) = year_str {
            match query.kind {
                Some(MediaKind::Movie) => params.push(("year", y.as_str())),
                Some(MediaKind::Series | MediaKind::Anime) => {
                    params.push(("first_air_date_year", y.as_str()))
                }
                None => {}
            }
        }

        let resp: TmdbSearchResponse = self
            .http
            .get_json(&url, &params, Some(&headers), &[secret], "tmdb")
            .await?;

        let matches = resp
            .results
            .into_iter()
            .filter_map(|item| {
                let kind = match query.kind {
                    Some(k) => k,
                    None => match item.media_type.as_deref() {
                        Some("movie") => MediaKind::Movie,
                        Some("tv") => {
                            if item.genre_ids.contains(&16) {
                                MediaKind::Anime
                            } else {
                                MediaKind::Series
                            }
                        }
                        _ => return None,
                    },
                };
                let name = item.title.or(item.name)?;
                let year = parse_year_from_str(
                    item.release_date
                        .as_deref()
                        .or(item.first_air_date.as_deref()),
                );
                Some(MetadataMatch {
                    name,
                    kind,
                    year,
                    external_ids: ExternalIds {
                        tmdb: Some(item.id),
                        ..ExternalIds::default()
                    },
                    overview: item.overview.filter(|s| !s.trim().is_empty()),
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
        let tmdb_id = ids.tmdb.ok_or_else(|| ExtensionError::InvalidInput {
            message: "tmdb fetch_title requires tmdb id".to_owned(),
        })?;
        let auth = self.auth_parts()?;
        let (auth_q, headers, secret) = (auth.query, auth.headers, auth.secret);

        let mut params: Vec<(&str, &str)> = vec![
            ("language", self.config.language.as_str()),
            ("append_to_response", "external_ids,alternative_titles"),
        ];
        if let Some(pair) = auth_q {
            params.push(pair);
        }

        match kind {
            MediaKind::Movie => {
                let url = format!("{}/movie/{tmdb_id}", self.base_url());
                let detail: TmdbMovieDetail = self
                    .http
                    .get_json(&url, &params, Some(&headers), &[secret], "tmdb")
                    .await?;
                let mut raw_aliases: Vec<String> = detail
                    .alternative_titles
                    .map(|at| at.titles.into_iter().map(|t| t.title).collect())
                    .unwrap_or_default();
                if let Some(orig) = detail.original_title {
                    raw_aliases.push(orig);
                }
                let aliases = dedup_strings(raw_aliases, &detail.title);
                let imdb = detail
                    .imdb_id
                    .or_else(|| detail.external_ids.as_ref().and_then(|e| e.imdb_id.clone()))
                    .filter(|s| !s.trim().is_empty());

                Ok(TitleMetadata {
                    name: detail.title,
                    kind: MediaKind::Movie,
                    year: parse_year_from_str(detail.release_date.as_deref()),
                    aliases,
                    external_ids: ExternalIds {
                        tmdb: Some(detail.id),
                        imdb,
                        ..ExternalIds::default()
                    },
                    aired_episode_count: None,
                    episodes: Vec::new(),
                })
            }
            MediaKind::Series | MediaKind::Anime => {
                let url = format!("{}/tv/{tmdb_id}", self.base_url());
                let detail: TmdbTvDetail = self
                    .http
                    .get_json(&url, &params, Some(&headers), &[secret], "tmdb")
                    .await?;

                let mut season_numbers: Vec<u32> =
                    detail.seasons.iter().map(|s| s.season_number).collect();
                season_numbers.sort_unstable();
                season_numbers.dedup();

                let mut episodes = Vec::new();
                let mut next_abs: u32 = 1;
                for season_num in season_numbers {
                    let season_url =
                        format!("{}/tv/{tmdb_id}/season/{season_num}", self.base_url());
                    let mut season_params = vec![("language", self.config.language.as_str())];
                    if let Some(pair) = auth_q {
                        season_params.push(pair);
                    }
                    let season_detail: TmdbSeasonDetail = self
                        .http
                        .get_json(
                            &season_url,
                            &season_params,
                            Some(&headers),
                            &[secret],
                            "tmdb",
                        )
                        .await?;
                    for ep in season_detail.episodes {
                        let abs = if ep.season_number > 0 {
                            let assigned = next_abs;
                            next_abs = next_abs.saturating_add(1);
                            Some(assigned)
                        } else {
                            None
                        };
                        episodes.push(EpisodeMetadata {
                            season_number: ep.season_number,
                            episode_number: ep.episode_number,
                            absolute_number: abs,
                            name: ep.name,
                            air_date: parse_date_ymd(ep.air_date.as_deref()),
                            canon_status: CanonStatus::Unknown,
                        });
                    }
                }

                let mut raw_aliases: Vec<String> = detail
                    .alternative_titles
                    .map(|at| at.results.into_iter().map(|t| t.title).collect())
                    .unwrap_or_default();
                if let Some(orig) = detail.original_name {
                    raw_aliases.push(orig);
                }
                let aliases = dedup_strings(raw_aliases, &detail.name);
                let aired_episode_count = compute_aired_episode_count(&episodes, today_utc());

                Ok(TitleMetadata {
                    name: detail.name,
                    kind,
                    year: parse_year_from_str(detail.first_air_date.as_deref()),
                    aliases,
                    external_ids: ExternalIds {
                        tmdb: Some(detail.id),
                        imdb: detail
                            .external_ids
                            .as_ref()
                            .and_then(|e| e.imdb_id.clone())
                            .filter(|s| !s.trim().is_empty()),
                        tvdb: detail.external_ids.as_ref().and_then(|e| e.tvdb_id),
                        ..ExternalIds::default()
                    },
                    aired_episode_count,
                    episodes,
                })
            }
        }
    }
}
