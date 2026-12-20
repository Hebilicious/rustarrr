use std::time::Duration;

use async_trait::async_trait;
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, MetadataMatch,
    MetadataQuery, MetadataSource, TitleMetadata,
};
use serde::Deserialize;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::{
    compute_aired_episode_count, dedup_strings, parse_date_ymd, parse_year_from_str, today_utc,
};

pub const DEFAULT_SKYHOOK_BASE_URL: &str = "https://skyhook.sonarr.tv";

#[derive(Clone, PartialEq, Eq)]
pub struct SkyHookConfig {
    pub id: String,
    pub base_url: String,
    pub language: String,
    pub timeout: Duration,
}

impl std::fmt::Debug for SkyHookConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkyHookConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("language", &self.language)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for SkyHookConfig {
    fn default() -> Self {
        Self {
            id: "skyhook".to_owned(),
            base_url: DEFAULT_SKYHOOK_BASE_URL.to_owned(),
            language: "en".to_owned(),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }
}

impl SkyHookConfig {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub struct SkyHookProvider {
    config: SkyHookConfig,
    http: MetaHttpClient,
}

impl SkyHookProvider {
    pub fn new(config: SkyHookConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    pub fn default_provider() -> Result<Self, ExtensionError> {
        Self::new(SkyHookConfig::default())
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkyHookShow {
    title: String,
    tvdb_id: Option<u64>,
    tmdb_id: Option<u64>,
    imdb_id: Option<String>,
    #[serde(default)]
    anidb_ids: Vec<u64>,
    #[serde(default)]
    ani_list_ids: Vec<u64>,
    #[serde(default)]
    mal_ids: Vec<u64>,
    first_aired: Option<String>,
    overview: Option<String>,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    alternative_titles: Vec<SkyHookAltTitle>,
    #[serde(default)]
    episodes: Vec<SkyHookEpisode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkyHookAltTitle {
    title: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SkyHookEpisode {
    season_number: u32,
    episode_number: u32,
    absolute_episode_number: Option<u32>,
    title: Option<String>,
    air_date: Option<String>,
    air_date_utc: Option<String>,
}

impl SkyHookShow {
    fn external_ids(&self) -> ExternalIds {
        ExternalIds {
            tmdb: self.tmdb_id,
            imdb: self.imdb_id.clone().filter(|s| !s.trim().is_empty()),
            tvdb: self.tvdb_id,
            anidb: self.anidb_ids.first().copied(),
            anilist: self.ani_list_ids.first().copied(),
            mal: self.mal_ids.first().copied(),
            jellyfin: None,
        }
    }

    fn inferred_kind(&self, requested: Option<MediaKind>) -> MediaKind {
        if let Some(kind) = requested {
            return kind;
        }
        let is_anime = !self.anidb_ids.is_empty()
            || !self.ani_list_ids.is_empty()
            || !self.mal_ids.is_empty()
            || self.genres.iter().any(|g| g.eq_ignore_ascii_case("anime"));
        if is_anime {
            MediaKind::Anime
        } else {
            MediaKind::Series
        }
    }
}

#[async_trait]
impl MetadataSource for SkyHookProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        if query.kind == Some(MediaKind::Movie) {
            return Err(ExtensionError::InvalidInput {
                message: "skyhook does not serve movie metadata".to_owned(),
            });
        }

        let url = format!(
            "{}/v1/tvdb/search/{}/",
            self.base_url(),
            self.config.language
        );
        let shows: Vec<SkyHookShow> = self
            .http
            .get_json(&url, &[("term", query.text.as_str())], None, &[], "skyhook")
            .await?;

        let matches = shows
            .into_iter()
            .filter_map(|show| {
                let year = parse_year_from_str(show.first_aired.as_deref());
                if let Some(target_year) = query.year
                    && year.is_some_and(|y| y != target_year)
                {
                    return None;
                }
                let kind = show.inferred_kind(query.kind);
                let external_ids = show.external_ids();
                Some(MetadataMatch {
                    name: show.title,
                    kind,
                    year,
                    external_ids,
                    overview: show.overview,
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
        if kind == MediaKind::Movie {
            return Err(ExtensionError::InvalidInput {
                message: "skyhook does not serve movie metadata".to_owned(),
            });
        }
        let tvdb_id = ids.tvdb.ok_or_else(|| ExtensionError::InvalidInput {
            message: "skyhook fetch_title requires tvdb id".to_owned(),
        })?;

        let url = format!(
            "{}/v1/tvdb/shows/{}/{}",
            self.base_url(),
            self.config.language,
            tvdb_id
        );
        let show: SkyHookShow = self.http.get_json(&url, &[], None, &[], "skyhook").await?;

        let episodes: Vec<EpisodeMetadata> = show
            .episodes
            .iter()
            .map(|ep| EpisodeMetadata {
                season_number: ep.season_number,
                episode_number: ep.episode_number,
                absolute_number: ep.absolute_episode_number,
                name: ep.title.clone(),
                air_date: parse_date_ymd(ep.air_date.as_deref())
                    .or_else(|| parse_date_ymd(ep.air_date_utc.as_deref())),
                canon_status: CanonStatus::Unknown,
            })
            .collect();

        let aired_episode_count = compute_aired_episode_count(&episodes, today_utc());
        let aliases = dedup_strings(
            show.alternative_titles
                .iter()
                .map(|a| a.title.clone())
                .collect(),
            &show.title,
        );
        let year = parse_year_from_str(show.first_aired.as_deref());
        let external_ids = show.external_ids();

        Ok(TitleMetadata {
            name: show.title,
            kind,
            year,
            aliases,
            external_ids,
            aired_episode_count,
            episodes,
        })
    }
}
