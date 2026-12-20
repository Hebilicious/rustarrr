use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use rustarrr_domain::{
    ExtensionError, ExternalIds, MediaKind, MetadataMatch, MetadataQuery, MetadataSource,
    TitleMetadata,
};
use serde::Deserialize;

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::{dedup_strings, parse_year_from_str};
use crate::secret::SecretString;

pub const DEFAULT_MAL_BASE_URL: &str = "https://api.myanimelist.net/v2";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MalAuth {
    ClientId(SecretString),
    BearerToken(SecretString),
}

#[derive(Clone, PartialEq, Eq)]
pub struct MalConfig {
    pub id: String,
    pub base_url: String,
    pub auth: MalAuth,
    pub timeout: Duration,
}

impl std::fmt::Debug for MalConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MalConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("auth", &self.auth)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl MalConfig {
    pub fn with_client_id(client_id: impl Into<SecretString>) -> Self {
        Self {
            id: "mal".to_owned(),
            base_url: DEFAULT_MAL_BASE_URL.to_owned(),
            auth: MalAuth::ClientId(client_id.into()),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_bearer_token(token: impl Into<SecretString>) -> Self {
        Self {
            id: "mal".to_owned(),
            base_url: DEFAULT_MAL_BASE_URL.to_owned(),
            auth: MalAuth::BearerToken(token.into()),
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

#[derive(Debug, Clone)]
pub struct MalProvider {
    config: MalConfig,
    http: MetaHttpClient,
}

impl MalProvider {
    pub fn new(config: MalConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }

    fn auth_headers(&self) -> Result<(HeaderMap, &str), ExtensionError> {
        let mut headers = HeaderMap::new();
        match &self.config.auth {
            MalAuth::ClientId(client_id) => {
                let value = HeaderValue::from_str(client_id.expose()).map_err(|_| {
                    ExtensionError::InvalidInput {
                        message: "invalid mal client id header".to_owned(),
                    }
                })?;
                headers.insert(HeaderName::from_static("x-mal-client-id"), value);
                Ok((headers, client_id.expose()))
            }
            MalAuth::BearerToken(token) => {
                let value =
                    HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
                        ExtensionError::InvalidInput {
                            message: "invalid mal bearer token header".to_owned(),
                        }
                    })?;
                headers.insert(AUTHORIZATION, value);
                Ok((headers, token.expose()))
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct MalSearchResponse {
    #[serde(default)]
    data: Vec<MalSearchEntry>,
}

#[derive(Debug, Deserialize)]
struct MalSearchEntry {
    node: MalAnimeNode,
}

#[derive(Debug, Deserialize)]
struct MalAltTitles {
    #[serde(default)]
    synonyms: Vec<String>,
    en: Option<String>,
    ja: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MalAnimeNode {
    id: u64,
    title: String,
    alternative_titles: Option<MalAltTitles>,
    start_date: Option<String>,
    num_episodes: Option<u32>,
    synopsis: Option<String>,
    status: Option<String>,
}

#[async_trait]
impl MetadataSource for MalProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        if let Some(kind) = query.kind
            && kind != MediaKind::Anime
        {
            return Err(ExtensionError::InvalidInput {
                message: "mal only serves anime metadata".to_owned(),
            });
        }
        let (headers, secret) = self.auth_headers()?;
        let url = format!("{}/anime", self.base_url());
        let resp: MalSearchResponse = self
            .http
            .get_json(
                &url,
                &[
                    ("q", query.text.as_str()),
                    ("limit", "10"),
                    (
                        "fields",
                        "alternative_titles,start_date,num_episodes,synopsis,status",
                    ),
                ],
                Some(&headers),
                &[secret],
                "mal",
            )
            .await?;

        let matches = resp
            .data
            .into_iter()
            .filter_map(|entry| {
                let node = entry.node;
                let year = parse_year_from_str(node.start_date.as_deref());
                if let Some(target_year) = query.year
                    && year.is_some_and(|y| y != target_year)
                {
                    return None;
                }
                Some(MetadataMatch {
                    name: node.title,
                    kind: MediaKind::Anime,
                    year,
                    external_ids: ExternalIds {
                        mal: Some(node.id),
                        ..ExternalIds::default()
                    },
                    overview: node.synopsis,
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
                message: "mal only serves anime metadata".to_owned(),
            });
        }
        let mal_id = ids.mal.ok_or_else(|| ExtensionError::InvalidInput {
            message: "mal fetch_title requires mal id".to_owned(),
        })?;
        let (headers, secret) = self.auth_headers()?;
        let url = format!("{}/anime/{mal_id}", self.base_url());
        let node: MalAnimeNode = self
            .http
            .get_json(
                &url,
                &[(
                    "fields",
                    "alternative_titles,start_date,num_episodes,synopsis,status",
                )],
                Some(&headers),
                &[secret],
                "mal",
            )
            .await?;

        let mut raw_aliases = Vec::new();
        if let Some(alt) = node.alternative_titles {
            if let Some(en) = alt.en {
                raw_aliases.push(en);
            }
            if let Some(ja) = alt.ja {
                raw_aliases.push(ja);
            }
            raw_aliases.extend(alt.synonyms);
        }
        let aliases = dedup_strings(raw_aliases, &node.title);

        let aired_episode_count = match node.status.as_deref() {
            Some("finished_airing") => node.num_episodes.filter(|&n| n > 0),
            Some("not_yet_aired") => Some(0),
            _ => None,
        };

        Ok(TitleMetadata {
            name: node.title,
            kind: MediaKind::Anime,
            year: parse_year_from_str(node.start_date.as_deref()),
            aliases,
            external_ids: ExternalIds {
                mal: Some(node.id),
                ..ExternalIds::default()
            },
            aired_episode_count,
            episodes: Vec::new(),
        })
    }
}
