use std::time::Duration;

use async_trait::async_trait;
use rustarrr_domain::{
    ExtensionError, ExternalIds, MediaKind, MetadataMatch, MetadataQuery, MetadataSource,
    TitleMetadata,
};
use serde::Deserialize;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::dedup_strings;

pub const DEFAULT_RADARR_PROXY_BASE_URL: &str = "https://api.radarr.video";

#[derive(Clone, PartialEq, Eq)]
pub struct RadarrProxyConfig {
    pub id: String,
    pub base_url: String,
    pub timeout: Duration,
}

impl std::fmt::Debug for RadarrProxyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadarrProxyConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for RadarrProxyConfig {
    fn default() -> Self {
        Self {
            id: "radarr-proxy".to_owned(),
            base_url: DEFAULT_RADARR_PROXY_BASE_URL.to_owned(),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }
}

impl RadarrProxyConfig {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct RadarrProxyProvider {
    config: RadarrProxyConfig,
    http: MetaHttpClient,
}

impl RadarrProxyProvider {
    pub fn new(config: RadarrProxyConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    pub fn default_provider() -> Result<Self, ExtensionError> {
        Self::new(RadarrProxyConfig::default())
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }
}

#[derive(Debug, Deserialize)]
struct RadarrMovie {
    #[serde(alias = "Title", alias = "title")]
    title: String,
    #[serde(default, alias = "Year", alias = "year")]
    year: Option<u16>,
    #[serde(default, alias = "TmdbId", alias = "tmdbId")]
    tmdb_id: Option<u64>,
    #[serde(default, alias = "ImdbId", alias = "imdbId")]
    imdb_id: Option<String>,
    #[serde(default, alias = "Overview", alias = "overview")]
    overview: Option<String>,
    #[serde(default, alias = "OriginalTitle", alias = "originalTitle")]
    original_title: Option<String>,
    #[serde(default, alias = "AlternativeTitles", alias = "alternativeTitles")]
    alternative_titles: Vec<RadarrAltTitle>,
}

#[derive(Debug, Deserialize)]
struct RadarrAltTitle {
    #[serde(alias = "Title", alias = "title")]
    title: String,
}

#[async_trait]
impl MetadataSource for RadarrProxyProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        if let Some(kind) = query.kind
            && kind != MediaKind::Movie
        {
            return Err(ExtensionError::InvalidInput {
                message: "radarr-proxy only serves movie metadata".to_owned(),
            });
        }

        let url = format!("{}/v1/search", self.base_url());
        let movies: Vec<RadarrMovie> = self
            .http
            .get_json(
                &url,
                &[("q", query.text.as_str())],
                None,
                &[],
                "radarr-proxy",
            )
            .await?;

        let matches = movies
            .into_iter()
            .filter_map(|movie| {
                if let Some(target_year) = query.year
                    && movie.year.is_some_and(|y| y != target_year)
                {
                    return None;
                }
                Some(MetadataMatch {
                    name: movie.title,
                    kind: MediaKind::Movie,
                    year: movie.year,
                    external_ids: ExternalIds {
                        tmdb: movie.tmdb_id,
                        imdb: movie.imdb_id.filter(|s| !s.trim().is_empty()),
                        ..ExternalIds::default()
                    },
                    overview: movie.overview,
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
        if kind != MediaKind::Movie {
            return Err(ExtensionError::InvalidInput {
                message: "radarr-proxy only serves movie metadata".to_owned(),
            });
        }

        let url = if let Some(tmdb_id) = ids.tmdb {
            format!("{}/v1/movie/{tmdb_id}", self.base_url())
        } else if let Some(imdb_id) = ids.imdb.as_deref().filter(|s| !s.trim().is_empty()) {
            format!("{}/v1/movie/imdb/{imdb_id}", self.base_url())
        } else {
            return Err(ExtensionError::InvalidInput {
                message: "radarr-proxy fetch_title requires tmdb or imdb id".to_owned(),
            });
        };

        let movie: RadarrMovie = self
            .http
            .get_json(&url, &[], None, &[], "radarr-proxy")
            .await?;

        let mut raw_aliases: Vec<String> = movie
            .alternative_titles
            .into_iter()
            .map(|a| a.title)
            .collect();
        if let Some(orig) = movie.original_title {
            raw_aliases.push(orig);
        }
        let aliases = dedup_strings(raw_aliases, &movie.title);

        Ok(TitleMetadata {
            name: movie.title,
            kind: MediaKind::Movie,
            year: movie.year,
            aliases,
            external_ids: ExternalIds {
                tmdb: movie.tmdb_id.or(ids.tmdb),
                imdb: movie
                    .imdb_id
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| ids.imdb.clone()),
                ..ExternalIds::default()
            },
            aired_episode_count: None,
            episodes: Vec::new(),
        })
    }
}
