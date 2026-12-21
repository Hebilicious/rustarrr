use std::time::Duration;

use async_trait::async_trait;
use chrono::DateTime;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, MetadataMatch,
    MetadataQuery, MetadataSource, TitleMetadata,
};
use serde::Deserialize;
use serde_json::json;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url};
use crate::providers::{compute_aired_episode_count, dedup_strings, today_utc};
use crate::secret::SecretString;

pub const DEFAULT_ANILIST_ENDPOINT: &str = "https://graphql.anilist.co";
const MAX_SCHEDULE_PAGES: u32 = 20;

const SEARCH_QUERY: &str = r#"
query ($search: String!) {
  Page(page: 1, perPage: 15) {
    media(search: $search, type: ANIME) {
      id
      idMal
      title { romaji english native }
      synonyms
      startDate { year }
      description(asHtml: false)
    }
  }
}
"#;

const FETCH_BY_ID_QUERY: &str = r#"
query ($id: Int, $idMal: Int, $schedulePage: Int) {
  Media(id: $id, idMal: $idMal, type: ANIME) {
    id
    idMal
    title { romaji english native }
    synonyms
    startDate { year }
    status
    episodes
    nextAiringEpisode { episode airingAt }
    airingSchedule(page: $schedulePage, perPage: 100) {
      pageInfo { hasNextPage }
      nodes { episode airingAt }
    }
  }
}
"#;

#[derive(Clone, PartialEq, Eq)]
pub struct AniListConfig {
    pub id: String,
    pub endpoint: String,
    pub access_token: Option<SecretString>,
    pub timeout: Duration,
}

impl std::fmt::Debug for AniListConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AniListConfig")
            .field("id", &self.id)
            .field("endpoint", &redact_url(&self.endpoint))
            .field("access_token", &self.access_token)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl Default for AniListConfig {
    fn default() -> Self {
        Self {
            id: "anilist".to_owned(),
            endpoint: DEFAULT_ANILIST_ENDPOINT.to_owned(),
            access_token: None,
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }
}

impl AniListConfig {
    pub fn with_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            ..Self::default()
        }
    }

    pub fn with_access_token(mut self, token: impl Into<SecretString>) -> Self {
        self.access_token = Some(token.into());
        self
    }
}

#[derive(Debug, Clone)]
pub struct AniListProvider {
    config: AniListConfig,
    http: MetaHttpClient,
}

impl AniListProvider {
    pub fn new(config: AniListConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    pub fn default_provider() -> Result<Self, ExtensionError> {
        Self::new(AniListConfig::default())
    }

    fn auth_headers(&self) -> Result<(HeaderMap, Vec<&str>), ExtensionError> {
        let mut headers = HeaderMap::new();
        let mut secrets = Vec::new();
        if let Some(token) = &self.config.access_token {
            let value =
                HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                    ExtensionError::InvalidInput {
                        message: "invalid anilist bearer token".to_owned(),
                    }
                })?;
            headers.insert(AUTHORIZATION, value);
            secrets.push(token.expose());
        }
        Ok((headers, secrets))
    }
}

#[derive(Debug, Deserialize)]
struct GraphQlResponse<T> {
    data: Option<T>,
    #[serde(default)]
    errors: Vec<GraphQlError>,
}

#[derive(Debug, Deserialize)]
struct GraphQlError {
    message: String,
    status: Option<u16>,
}

#[derive(Debug, Deserialize)]
struct SearchData {
    #[serde(rename = "Page")]
    page: Option<SearchPage>,
}

#[derive(Debug, Deserialize)]
struct SearchPage {
    #[serde(default)]
    media: Vec<AniListMedia>,
}

#[derive(Debug, Deserialize)]
struct MediaData {
    #[serde(rename = "Media")]
    media: Option<AniListMedia>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AniListMedia {
    id: u64,
    id_mal: Option<u64>,
    title: AniListTitle,
    #[serde(default)]
    synonyms: Vec<String>,
    start_date: Option<AniListDate>,
    description: Option<String>,
    status: Option<String>,
    episodes: Option<u32>,
    next_airing_episode: Option<AniListAiringNode>,
    airing_schedule: Option<AniListAiringSchedule>,
}

#[derive(Debug, Deserialize)]
struct AniListTitle {
    romaji: Option<String>,
    english: Option<String>,
    native: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AniListDate {
    year: Option<u16>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AniListPageInfo {
    #[serde(default)]
    has_next_page: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AniListAiringSchedule {
    #[serde(default)]
    page_info: Option<AniListPageInfo>,
    #[serde(default)]
    nodes: Vec<AniListAiringNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AniListAiringNode {
    episode: u32,
    airing_at: i64,
}

fn primary_title(title: &AniListTitle) -> String {
    title
        .english
        .clone()
        .or_else(|| title.romaji.clone())
        .or_else(|| title.native.clone())
        .unwrap_or_default()
}

fn collect_aliases(media: &AniListMedia, primary: &str) -> Vec<String> {
    let mut raw = Vec::new();
    if let Some(ref s) = media.title.english {
        raw.push(s.clone());
    }
    if let Some(ref s) = media.title.romaji {
        raw.push(s.clone());
    }
    if let Some(ref s) = media.title.native {
        raw.push(s.clone());
    }
    raw.extend(media.synonyms.iter().cloned());
    dedup_strings(raw, primary)
}

fn check_graphql_errors<T>(resp: GraphQlResponse<T>) -> Result<T, ExtensionError> {
    if let Some(err) = resp.errors.first() {
        return match err.status {
            Some(404) => Err(ExtensionError::NotFound {
                message: err.message.clone(),
            }),
            Some(401 | 403) => Err(ExtensionError::Unauthorized {
                message: err.message.clone(),
            }),
            Some(429) => Err(ExtensionError::RateLimited {
                message: err.message.clone(),
                retry_after_secs: None,
            }),
            _ => Err(ExtensionError::Unavailable {
                message: err.message.clone(),
            }),
        };
    }
    resp.data.ok_or_else(|| ExtensionError::NotFound {
        message: "anilist returned empty data".to_owned(),
    })
}

#[async_trait]
impl MetadataSource for AniListProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        if let Some(kind) = query.kind
            && kind != MediaKind::Anime
        {
            return Err(ExtensionError::InvalidInput {
                message: "anilist only serves anime metadata".to_owned(),
            });
        }
        let (headers, secrets) = self.auth_headers()?;
        let body = json!({
            "query": SEARCH_QUERY,
            "variables": { "search": query.text },
        });
        let resp: GraphQlResponse<SearchData> = self
            .http
            .post_json(
                &self.config.endpoint,
                Some(&headers),
                &body,
                &secrets,
                "anilist",
            )
            .await?;
        let data = check_graphql_errors(resp)?;
        let media = data.page.map(|p| p.media).unwrap_or_default();

        let matches = media
            .into_iter()
            .filter_map(|item| {
                let year = item.start_date.as_ref().and_then(|d| d.year);
                if let Some(target_year) = query.year
                    && year.is_some_and(|y| y != target_year)
                {
                    return None;
                }
                let name = primary_title(&item.title);
                if name.is_empty() {
                    return None;
                }
                Some(MetadataMatch {
                    name,
                    kind: MediaKind::Anime,
                    year,
                    external_ids: ExternalIds {
                        anilist: Some(item.id),
                        mal: item.id_mal,
                        ..ExternalIds::default()
                    },
                    overview: item.description,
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
        if kind != MediaKind::Anime {
            return Err(ExtensionError::InvalidInput {
                message: "anilist only serves anime metadata".to_owned(),
            });
        }
        if ids.anilist.is_none() && ids.mal.is_none() {
            return Err(ExtensionError::InvalidInput {
                message: "anilist fetch_title requires anilist or mal id".to_owned(),
            });
        }
        let (headers, secrets) = self.auth_headers()?;

        let mut first_media: Option<AniListMedia> = None;
        let mut episodes: Vec<EpisodeMetadata> = Vec::new();

        for page in 1..=MAX_SCHEDULE_PAGES {
            let mut variables = serde_json::Map::new();
            if let Some(id) = ids.anilist {
                variables.insert("id".to_owned(), json!(id));
            }
            if let Some(id_mal) = ids.mal {
                variables.insert("idMal".to_owned(), json!(id_mal));
            }
            variables.insert("schedulePage".to_owned(), json!(page));
            let body = json!({
                "query": FETCH_BY_ID_QUERY,
                "variables": variables,
            });
            let resp: GraphQlResponse<MediaData> = self
                .http
                .post_json(
                    &self.config.endpoint,
                    Some(&headers),
                    &body,
                    &secrets,
                    "anilist",
                )
                .await?;
            let data = check_graphql_errors(resp)?;
            let media = data.media.ok_or_else(|| ExtensionError::NotFound {
                message: "anime not found on anilist".to_owned(),
            })?;

            let has_next = media
                .airing_schedule
                .as_ref()
                .and_then(|s| s.page_info.as_ref())
                .is_some_and(|p| p.has_next_page);

            if let Some(sched) = &media.airing_schedule {
                for node in &sched.nodes {
                    episodes.push(EpisodeMetadata {
                        season_number: 1,
                        episode_number: node.episode,
                        absolute_number: Some(node.episode),
                        name: None,
                        air_date: DateTime::from_timestamp(node.airing_at, 0)
                            .map(|dt| dt.date_naive()),
                        canon_status: CanonStatus::Unknown,
                    });
                }
            }

            if first_media.is_none() {
                first_media = Some(media);
            }
            if !has_next {
                break;
            }
        }

        let media = first_media.ok_or_else(|| ExtensionError::NotFound {
            message: "anime not found on anilist".to_owned(),
        })?;
        if let Some(next) = &media.next_airing_episode
            && !episodes
                .iter()
                .any(|e| e.season_number == 1 && e.episode_number == next.episode)
        {
            episodes.push(EpisodeMetadata {
                season_number: 1,
                episode_number: next.episode,
                absolute_number: Some(next.episode),
                name: None,
                air_date: DateTime::from_timestamp(next.airing_at, 0).map(|dt| dt.date_naive()),
                canon_status: CanonStatus::Unknown,
            });
        }
        episodes.sort_by_key(|e| (e.season_number, e.episode_number));
        episodes.dedup_by_key(|e| (e.season_number, e.episode_number));

        let name = primary_title(&media.title);
        let aliases = collect_aliases(&media, &name);
        let year = media.start_date.as_ref().and_then(|d| d.year);

        let aired_episode_count = if let Some(next) = &media.next_airing_episode {
            Some(next.episode.saturating_sub(1))
        } else if media.status.as_deref() == Some("FINISHED") {
            media
                .episodes
                .or_else(|| compute_aired_episode_count(&episodes, today_utc()))
        } else if media.status.as_deref() == Some("NOT_YET_RELEASED") {
            Some(0)
        } else {
            compute_aired_episode_count(&episodes, today_utc())
        };

        Ok(TitleMetadata {
            name,
            kind: MediaKind::Anime,
            year,
            aliases,
            external_ids: ExternalIds {
                anilist: Some(media.id),
                mal: media.id_mal.or(ids.mal),
                ..ExternalIds::default()
            },
            aired_episode_count,
            episodes,
        })
    }
}
