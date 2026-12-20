use std::time::Duration;

use async_trait::async_trait;
use quick_xml::events::{BytesRef, Event};
use quick_xml::{Reader, XmlVersion};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, MediaKind, MetadataMatch,
    MetadataQuery, MetadataSource, TitleMetadata,
};

use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};
use crate::providers::{
    compute_aired_episode_count, dedup_strings, parse_date_ymd, parse_year_from_str, today_utc,
};
use crate::secret::SecretString;

pub const DEFAULT_ANIDB_BASE_URL: &str = "http://api.anidb.net:9001";

#[derive(Clone, PartialEq, Eq)]
pub struct AniDbConfig {
    pub id: String,
    pub base_url: String,
    pub client: SecretString,
    pub client_ver: u16,
    pub timeout: Duration,
}

impl std::fmt::Debug for AniDbConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AniDbConfig")
            .field("id", &self.id)
            .field("base_url", &redact_url(&self.base_url))
            .field("client", &self.client)
            .field("client_ver", &self.client_ver)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl AniDbConfig {
    pub fn new(client: impl Into<SecretString>, client_ver: u16) -> Self {
        Self {
            id: "anidb".to_owned(),
            base_url: DEFAULT_ANIDB_BASE_URL.to_owned(),
            client: client.into(),
            client_ver,
            timeout: DEFAULT_HTTP_TIMEOUT,
        }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }
}

#[derive(Debug, Clone)]
pub struct AniDbProvider {
    config: AniDbConfig,
    http: MetaHttpClient,
}

impl AniDbProvider {
    pub fn new(config: AniDbConfig) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(config.timeout)?;
        Ok(Self { config, http })
    }

    fn base_url(&self) -> String {
        trim_trailing_slash(&self.config.base_url)
    }
}

#[derive(Default)]
struct ParsedAniDbAnime {
    main_title: Option<String>,
    english_title: Option<String>,
    aliases: Vec<String>,
    start_date: Option<String>,
    episodes: Vec<EpisodeMetadata>,
    error_code: Option<u32>,
    error_text: Option<String>,
}

fn resolve_general_ref(entity: &BytesRef<'_>) -> String {
    let raw = entity.as_ref();
    match raw {
        "amp" => "&".to_owned(),
        "lt" => "<".to_owned(),
        "gt" => ">".to_owned(),
        "quot" => "\"".to_owned(),
        "apos" => "'".to_owned(),
        _ => entity
            .resolve_char_ref()
            .ok()
            .flatten()
            .map(|c| c.to_string())
            .unwrap_or_else(|| format!("&{raw};")),
    }
}

fn parse_anidb_xml(xml: &str) -> Result<ParsedAniDbAnime, ExtensionError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut out = ParsedAniDbAnime::default();
    let mut path: Vec<String> = Vec::new();
    let mut current_text = String::new();
    let mut cur_title_type: Option<String> = None;
    let mut cur_title_lang: Option<String> = None;
    let mut in_episode = false;
    let mut ep_type: u8 = 1;
    let mut ep_no: Option<u32> = None;
    let mut ep_air_date: Option<String> = None;
    let mut ep_en_title: Option<String> = None;
    let mut ep_fallback_title: Option<String> = None;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let name = e.name().as_ref().to_owned();
                current_text.clear();
                if name == "error" {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == "code" {
                            out.error_code = attr.value.parse().ok();
                        }
                    }
                } else if name == "episode" && path.last().map(String::as_str) == Some("episodes") {
                    in_episode = true;
                    ep_type = 1;
                    ep_no = None;
                    ep_air_date = None;
                    ep_en_title = None;
                    ep_fallback_title = None;
                } else if name == "epno" && in_episode {
                    ep_type = 1;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == "type" {
                            ep_type = attr.value.parse().unwrap_or(1);
                        }
                    }
                } else if name == "title" {
                    cur_title_type = None;
                    cur_title_lang = None;
                    for attr in e.attributes().flatten() {
                        match attr.key.as_ref() {
                            "type" => {
                                cur_title_type = Some(attr.value.into_owned());
                            }
                            "xml:lang" | "lang" => {
                                cur_title_lang = Some(attr.value.into_owned());
                            }
                            _ => {}
                        }
                    }
                }
                path.push(name);
            }
            Ok(Event::Text(e)) => {
                current_text.push_str(&e.xml_content(XmlVersion::Implicit1_0));
            }
            Ok(Event::GeneralRef(e)) => {
                current_text.push_str(&resolve_general_ref(&e));
            }
            Ok(Event::End(ref e)) => {
                let name = e.name().as_ref().to_owned();
                let text = current_text.trim().to_owned();
                current_text.clear();
                let parent = path
                    .len()
                    .checked_sub(2)
                    .and_then(|idx| path.get(idx))
                    .map(String::as_str)
                    .unwrap_or("");

                if !text.is_empty() {
                    if name == "error" {
                        out.error_text = Some(text);
                    } else if name == "startdate" && parent == "anime" {
                        out.start_date = Some(text);
                    } else if name == "title" && parent == "titles" {
                        if cur_title_type.as_deref() == Some("main") {
                            out.main_title = Some(text.clone());
                        } else if cur_title_type.as_deref() == Some("official")
                            && cur_title_lang.as_deref() == Some("en")
                            && out.english_title.is_none()
                        {
                            out.english_title = Some(text.clone());
                        }
                        out.aliases.push(text);
                    } else if in_episode {
                        match name.as_str() {
                            "epno" => {
                                let digits: String =
                                    text.chars().skip_while(|c| !c.is_ascii_digit()).collect();
                                ep_no = digits.parse::<u32>().ok();
                            }
                            "airdate" => {
                                ep_air_date = Some(text);
                            }
                            "title" => {
                                if cur_title_lang.as_deref() == Some("en") && ep_en_title.is_none()
                                {
                                    ep_en_title = Some(text);
                                } else if ep_fallback_title.is_none() {
                                    ep_fallback_title = Some(text);
                                }
                            }
                            _ => {}
                        }
                    }
                }

                if name == "episode" && in_episode {
                    // AniDB epno type 1 = regular episode, type 2 = special (S00).
                    if let Some(num) = ep_no
                        && (ep_type == 1 || ep_type == 2)
                    {
                        let season_number = if ep_type == 1 { 1 } else { 0 };
                        out.episodes.push(EpisodeMetadata {
                            season_number,
                            episode_number: num,
                            absolute_number: if ep_type == 1 { Some(num) } else { None },
                            name: ep_en_title.take().or_else(|| ep_fallback_title.take()),
                            air_date: parse_date_ymd(ep_air_date.as_deref()),
                            canon_status: CanonStatus::Unknown,
                        });
                    }
                    in_episode = false;
                }
                path.pop();
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(ExtensionError::Unavailable {
                    message: format!("anidb xml parse error: {err}"),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    if let Some(err_text) = out.error_text {
        return match out.error_code {
            Some(500) => Err(ExtensionError::RateLimited {
                message: format!("anidb banned/rate-limited: {err_text}"),
                retry_after_secs: Some(3600),
            }),
            Some(302 | 303 | 501 | 502) => Err(ExtensionError::Unauthorized {
                message: format!("anidb auth error: {err_text}"),
            }),
            _ => Err(ExtensionError::NotFound { message: err_text }),
        };
    }

    out.episodes
        .sort_by_key(|ep| (ep.season_number, ep.episode_number));
    Ok(out)
}

#[async_trait]
impl MetadataSource for AniDbProvider {
    fn id(&self) -> &str {
        &self.config.id
    }

    async fn search(&self, _query: &MetadataQuery) -> Result<Vec<MetadataMatch>, ExtensionError> {
        Err(ExtensionError::Unavailable {
            message: "anidb HTTP API does not support free-text search; use Fribb/SkyHook/AniList"
                .to_owned(),
        })
    }

    async fn fetch_title(
        &self,
        ids: &ExternalIds,
        kind: MediaKind,
    ) -> Result<TitleMetadata, ExtensionError> {
        if kind != MediaKind::Anime {
            return Err(ExtensionError::InvalidInput {
                message: "anidb only serves anime metadata".to_owned(),
            });
        }
        let aid = ids.anidb.ok_or_else(|| ExtensionError::InvalidInput {
            message: "anidb fetch_title requires anidb id".to_owned(),
        })?;
        let aid_str = aid.to_string();
        let ver_str = self.config.client_ver.to_string();
        let url = format!("{}/httpapi", self.base_url());
        let xml = self
            .http
            .get_text(
                &url,
                &[
                    ("request", "anime"),
                    ("client", self.config.client.expose()),
                    ("clientver", ver_str.as_str()),
                    ("protover", "1"),
                    ("aid", aid_str.as_str()),
                ],
                None,
                &[self.config.client.expose()],
                "anidb",
            )
            .await?;

        let parsed = parse_anidb_xml(&xml)?;
        let name =
            parsed
                .english_title
                .or(parsed.main_title)
                .ok_or_else(|| ExtensionError::NotFound {
                    message: format!("anidb anime {aid} missing title"),
                })?;
        let aliases = dedup_strings(parsed.aliases, &name);
        let aired_episode_count = compute_aired_episode_count(&parsed.episodes, today_utc());

        Ok(TitleMetadata {
            name,
            kind: MediaKind::Anime,
            year: parse_year_from_str(parsed.start_date.as_deref()),
            aliases,
            external_ids: ExternalIds {
                anidb: Some(aid),
                ..ExternalIds::default()
            },
            aired_episode_count,
            episodes: parsed.episodes,
        })
    }
}
