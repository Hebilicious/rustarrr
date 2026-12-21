use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use rustarrr_domain::{
    CanonStatus, EpisodeMetadata, ExtensionError, ExternalIds, ParsedRelease, ReleaseType,
    TitleMetadata,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::cache::{CachedValue, MetadataCache};
use crate::http::{DEFAULT_HTTP_TIMEOUT, MetaHttpClient, redact_url, trim_trailing_slash};

pub const DEFAULT_FRIBB_URL: &str =
    "https://raw.githubusercontent.com/Fribb/anime-lists/master/anime-list-full.json";
pub const DEFAULT_XEM_BASE_URL: &str = "https://thexem.info";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FribbSeasonRef {
    #[serde(default)]
    pub tvdb: Option<u32>,
    #[serde(default)]
    pub tmdb: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FribbEpisodeOffset {
    #[serde(default, deserialize_with = "deserialize_nonneg_u32")]
    pub tvdb: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_nonneg_u32")]
    pub tmdb: Option<u32>,
}

fn deserialize_nonneg_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<i64> = Option::deserialize(deserializer)?;
    Ok(raw.and_then(|v| u32::try_from(v).ok()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FribbEntry {
    #[serde(default, rename = "type")]
    pub media_type: Option<String>,
    #[serde(default, alias = "thetvdb_id")]
    pub tvdb_id: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_fribb_tmdb_id")]
    pub themoviedb_id: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_fribb_imdb_ids")]
    pub imdb_id: Vec<String>,
    #[serde(default)]
    pub anidb_id: Option<u64>,
    #[serde(default)]
    pub anilist_id: Option<u64>,
    #[serde(default)]
    pub mal_id: Option<u64>,
    #[serde(default)]
    pub season: Option<FribbSeasonRef>,
    #[serde(default)]
    pub episode_offset: Option<FribbEpisodeOffset>,
}

impl FribbEntry {
    pub fn tvdb_season(&self) -> Option<u32> {
        self.season.as_ref().and_then(|s| s.tvdb)
    }

    pub fn tvdb_episode_offset(&self) -> u32 {
        self.episode_offset
            .as_ref()
            .and_then(|o| o.tvdb)
            .unwrap_or(0)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawFribbMovieId {
    Single(u64),
    Many(Vec<u64>),
    Str(String),
}

impl RawFribbMovieId {
    fn first_id(self) -> Option<u64> {
        match self {
            Self::Single(id) => Some(id),
            Self::Many(ids) => ids.into_iter().next(),
            Self::Str(s) => s.trim().parse::<u64>().ok(),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawFribbTmdb {
    Id(u64),
    Typed {
        tv: Option<u64>,
        movie: Option<RawFribbMovieId>,
    },
    Str(String),
}

fn deserialize_fribb_tmdb_id<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<RawFribbTmdb> = Option::deserialize(deserializer)?;
    Ok(match raw {
        Some(RawFribbTmdb::Id(id)) => Some(id),
        Some(RawFribbTmdb::Typed { tv, movie }) => tv.or_else(|| movie.and_then(|m| m.first_id())),
        Some(RawFribbTmdb::Str(s)) => s.trim().parse::<u64>().ok(),
        None => None,
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawFribbImdb {
    Single(String),
    Many(Vec<String>),
}

fn deserialize_fribb_imdb_ids<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw: Option<RawFribbImdb> = Option::deserialize(deserializer)?;
    Ok(match raw {
        Some(RawFribbImdb::Single(s)) if !s.trim().is_empty() => vec![s],
        Some(RawFribbImdb::Many(v)) => v.into_iter().filter(|s| !s.trim().is_empty()).collect(),
        _ => Vec::new(),
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FribbIndex {
    entries: Vec<FribbEntry>,
}

impl FribbIndex {
    pub fn from_entries(entries: Vec<FribbEntry>) -> Self {
        Self { entries }
    }

    pub fn from_json_str(raw: &str) -> Result<Self, ExtensionError> {
        let entries: Vec<FribbEntry> =
            serde_json::from_str(raw).map_err(|err| ExtensionError::Unavailable {
                message: format!("failed to parse Fribb anime-lists JSON: {err}"),
            })?;
        Ok(Self { entries })
    }

    pub fn entries(&self) -> &[FribbEntry] {
        &self.entries
    }

    pub fn find_by_ids(&self, ids: &ExternalIds) -> Vec<&FribbEntry> {
        self.entries
            .iter()
            .filter(|entry| {
                ids.anidb.is_some_and(|id| entry.anidb_id == Some(id))
                    || ids.anilist.is_some_and(|id| entry.anilist_id == Some(id))
                    || ids.mal.is_some_and(|id| entry.mal_id == Some(id))
                    || ids.tvdb.is_some_and(|id| entry.tvdb_id == Some(id))
                    || ids.tmdb.is_some_and(|id| entry.themoviedb_id == Some(id))
                    || ids
                        .imdb
                        .as_deref()
                        .is_some_and(|imdb| entry.imdb_id.iter().any(|e| e == imdb))
            })
            .collect()
    }

    pub fn cours_for_tvdb(&self, tvdb_id: u64) -> Vec<FribbEntry> {
        let mut cours: Vec<FribbEntry> = self
            .entries
            .iter()
            .filter(|entry| {
                entry.tvdb_id == Some(tvdb_id)
                    && entry
                        .media_type
                        .as_deref()
                        .is_none_or(|t| !t.eq_ignore_ascii_case("MOVIE"))
                    && entry.tvdb_season().is_some_and(|s| s > 0)
            })
            .cloned()
            .collect();
        cours.sort_by_key(|c| (c.tvdb_season().unwrap_or(0), c.tvdb_episode_offset()));
        cours
    }

    pub fn enrich_external_ids(&self, ids: &ExternalIds) -> ExternalIds {
        let mut enriched = ids.clone();
        let has_cour_id = ids.anidb.is_some() || ids.anilist.is_some() || ids.mal.is_some();

        if has_cour_id {
            if let Some(entry) = self.entries.iter().find(|entry| {
                ids.anidb.is_some_and(|id| entry.anidb_id == Some(id))
                    || ids.anilist.is_some_and(|id| entry.anilist_id == Some(id))
                    || ids.mal.is_some_and(|id| entry.mal_id == Some(id))
            }) {
                enriched.tvdb = enriched.tvdb.or(entry.tvdb_id);
                enriched.tmdb = enriched.tmdb.or(entry.themoviedb_id);
                if enriched.imdb.is_none() {
                    enriched.imdb = entry.imdb_id.first().cloned();
                }
                enriched.anidb = enriched.anidb.or(entry.anidb_id);
                enriched.anilist = enriched.anilist.or(entry.anilist_id);
                enriched.mal = enriched.mal.or(entry.mal_id);
            }
            return enriched;
        }

        let matches = self.find_by_ids(ids);
        if let Some(first) = matches
            .iter()
            .copied()
            .min_by_key(|e| (e.tvdb_season().unwrap_or(u32::MAX), e.tvdb_episode_offset()))
        {
            enriched.tvdb = enriched.tvdb.or(first.tvdb_id);
            enriched.tmdb = enriched.tmdb.or(first.themoviedb_id);
            if enriched.imdb.is_none() {
                enriched.imdb = first.imdb_id.first().cloned();
            }
            if matches.len() == 1 {
                enriched.anidb = enriched.anidb.or(first.anidb_id);
                enriched.anilist = enriched.anilist.or(first.anilist_id);
                enriched.mal = enriched.mal.or(first.mal_id);
            }
        }
        enriched
    }
}

#[derive(Clone)]
pub struct FribbClient {
    url: String,
    http: MetaHttpClient,
}

impl std::fmt::Debug for FribbClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FribbClient")
            .field("url", &redact_url(&self.url))
            .finish_non_exhaustive()
    }
}

impl FribbClient {
    pub fn new(url: impl Into<String>, timeout: Duration) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(timeout)?;
        Ok(Self {
            url: url.into(),
            http,
        })
    }

    pub fn default_client() -> Result<Self, ExtensionError> {
        Self::new(DEFAULT_FRIBB_URL, DEFAULT_HTTP_TIMEOUT)
    }

    pub async fn fetch(&self) -> Result<FribbIndex, ExtensionError> {
        let raw = self
            .http
            .get_text(&self.url, &[], None, &[], "fribb")
            .await?;
        FribbIndex::from_json_str(&raw)
    }

    pub async fn fetch_cached(
        &self,
        cache: &dyn MetadataCache,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> Result<FribbIndex, ExtensionError> {
        const NS: &str = "fribb";
        const KEY: &str = "anime-list-full";

        if let Some(cached) = cache.get(NS, KEY).await?
            && !cached.is_expired(now)
            && let Ok(index) = serde_json::from_str::<FribbIndex>(&cached.payload)
        {
            return Ok(index);
        }

        let index = self.fetch().await?;
        let payload = serde_json::to_string(&index).map_err(|err| ExtensionError::Internal {
            message: format!("failed to serialize Fribb index: {err}"),
        })?;
        let chrono_ttl =
            ChronoDuration::from_std(ttl).unwrap_or_else(|_| ChronoDuration::hours(24));
        cache
            .put(
                NS,
                KEY,
                CachedValue {
                    payload,
                    cached_at: now,
                    expires_at: now + chrono_ttl,
                },
            )
            .await?;
        Ok(index)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct XemCoordinate {
    pub season: u32,
    pub episode: u32,
    #[serde(default)]
    pub absolute: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct XemRow {
    pub tvdb: Option<XemCoordinate>,
    pub scene: Option<XemCoordinate>,
    pub anidb: Option<XemCoordinate>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct XemMapping {
    pub origin: String,
    pub origin_id: u64,
    pub rows: Vec<XemRow>,
}

#[derive(Debug, Deserialize)]
struct XemApiResponse {
    result: String,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    data: Vec<XemRow>,
}

impl XemMapping {
    pub fn from_api_json(origin: &str, origin_id: u64, raw: &str) -> Result<Self, ExtensionError> {
        let resp: XemApiResponse =
            serde_json::from_str(raw).map_err(|err| ExtensionError::Unavailable {
                message: format!("failed to parse XEM response: {err}"),
            })?;
        if resp.result.eq_ignore_ascii_case("failure") {
            return Err(ExtensionError::NotFound {
                message: resp
                    .message
                    .unwrap_or_else(|| format!("XEM mapping not found for {origin}:{origin_id}")),
            });
        }
        Ok(Self {
            origin: origin.to_owned(),
            origin_id,
            rows: resp.data,
        })
    }
}

#[derive(Clone)]
pub struct XemClient {
    base_url: String,
    http: MetaHttpClient,
}

impl std::fmt::Debug for XemClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XemClient")
            .field("base_url", &redact_url(&self.base_url))
            .finish_non_exhaustive()
    }
}

impl XemClient {
    pub fn new(base_url: impl Into<String>, timeout: Duration) -> Result<Self, ExtensionError> {
        let http = MetaHttpClient::new(timeout)?;
        Ok(Self {
            base_url: trim_trailing_slash(&base_url.into()),
            http,
        })
    }

    pub fn default_client() -> Result<Self, ExtensionError> {
        Self::new(DEFAULT_XEM_BASE_URL, DEFAULT_HTTP_TIMEOUT)
    }

    pub async fn fetch(&self, origin: &str, origin_id: u64) -> Result<XemMapping, ExtensionError> {
        let url = format!("{}/map/all", self.base_url);
        let id_str = origin_id.to_string();
        let raw = self
            .http
            .get_text(
                &url,
                &[("id", id_str.as_str()), ("origin", origin)],
                None,
                &[],
                "xem",
            )
            .await?;
        XemMapping::from_api_json(origin, origin_id, &raw)
    }

    pub async fn fetch_cached(
        &self,
        origin: &str,
        origin_id: u64,
        cache: &dyn MetadataCache,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> Result<XemMapping, ExtensionError> {
        const NS: &str = "xem";
        let key = format!("{origin}:{origin_id}");

        if let Some(cached) = cache.get(NS, &key).await?
            && !cached.is_expired(now)
            && let Ok(mapping) = serde_json::from_str::<XemMapping>(&cached.payload)
        {
            return Ok(mapping);
        }

        let mapping = self.fetch(origin, origin_id).await?;
        let payload = serde_json::to_string(&mapping).map_err(|err| ExtensionError::Internal {
            message: format!("failed to serialize XEM mapping: {err}"),
        })?;
        let chrono_ttl =
            ChronoDuration::from_std(ttl).unwrap_or_else(|_| ChronoDuration::hours(24));
        cache
            .put(
                NS,
                &key,
                CachedValue {
                    payload,
                    cached_at: now,
                    expires_at: now + chrono_ttl,
                },
            )
            .await?;
        Ok(mapping)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonFillerMap {
    by_absolute: HashMap<u32, CanonStatus>,
    by_seasonal: HashMap<(u32, u32), CanonStatus>,
}

impl CanonFillerMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_absolute(mut self, absolute: u32, status: CanonStatus) -> Self {
        self.by_absolute.insert(absolute, status);
        self
    }

    pub fn with_seasonal(mut self, season: u32, episode: u32, status: CanonStatus) -> Self {
        self.by_seasonal.insert((season, episode), status);
        self
    }

    pub fn with_absolute_range(mut self, start: u32, end: u32, status: CanonStatus) -> Self {
        for abs in start..=end {
            self.by_absolute.insert(abs, status);
        }
        self
    }

    pub fn classify(
        &self,
        season: u32,
        episode: u32,
        absolute: Option<u32>,
    ) -> Option<CanonStatus> {
        self.by_seasonal
            .get(&(season, episode))
            .copied()
            .or_else(|| absolute.and_then(|abs| self.by_absolute.get(&abs).copied()))
    }

    pub fn apply_to_title(&self, title: &mut TitleMetadata) {
        for ep in &mut title.episodes {
            if let Some(status) =
                self.classify(ep.season_number, ep.episode_number, ep.absolute_number)
            {
                ep.canon_status = status;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum CourId {
    AniDb { id: u64 },
    AniList { id: u64 },
    Mal { id: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CourEpisodeRef {
    pub anidb_id: Option<u64>,
    pub anilist_id: Option<u64>,
    pub mal_id: Option<u64>,
    pub cour_episode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappedEpisode {
    pub tvdb_season: u32,
    pub tvdb_episode: u32,
    pub tvdb_absolute: Option<u32>,
    pub scene_season: Option<u32>,
    pub scene_episode: Option<u32>,
    pub scene_absolute: Option<u32>,
    pub anidb_id: Option<u64>,
    pub anilist_id: Option<u64>,
    pub mal_id: Option<u64>,
    pub cour_episode: Option<u32>,
    pub name: Option<String>,
    pub air_date: Option<NaiveDate>,
    pub canon_status: CanonStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum UnmatchedEpisodeRef {
    Absolute { season: Option<u32>, episode: u32 },
    Seasonal { season: u32, episode: u32 },
    Season { season: u32 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedReleaseEpisodes {
    pub episodes: Vec<MappedEpisode>,
    pub unmatched: Vec<UnmatchedEpisodeRef>,
}

impl ResolvedReleaseEpisodes {
    pub fn is_pure_filler(&self) -> bool {
        !self.episodes.is_empty()
            && self
                .episodes
                .iter()
                .all(|ep| ep.canon_status == CanonStatus::Filler)
    }

    pub fn has_canon(&self) -> bool {
        self.episodes.iter().any(|ep| {
            matches!(
                ep.canon_status,
                CanonStatus::Canon | CanonStatus::MixedCanonFiller
            )
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnimeEpisodeMap {
    episodes: Vec<MappedEpisode>,
    by_tvdb_se: HashMap<(u32, u32), usize>,
    by_tvdb_abs: HashMap<u32, usize>,
    by_scene_se: HashMap<(u32, u32), usize>,
    by_scene_season_abs: HashMap<(u32, u32), usize>,
    by_unique_scene_abs: HashMap<u32, usize>,
    by_cour: HashMap<(CourId, u32), usize>,
    seasons: BTreeMap<u32, Vec<usize>>,
    #[serde(default)]
    scene_seasons: BTreeMap<u32, Vec<usize>>,
}

pub(crate) fn requested_pack_seasons(release: &ParsedRelease) -> Vec<u32> {
    if !release.episodes.is_empty() || !release.absolute_episodes.is_empty() {
        return Vec::new();
    }
    if release.release_type == ReleaseType::SeasonPack
        || !release.seasons.is_empty()
        || release.season.is_some()
    {
        if !release.seasons.is_empty() {
            release.seasons.clone()
        } else {
            release.season.into_iter().collect()
        }
    } else {
        Vec::new()
    }
}

impl AnimeEpisodeMap {
    pub fn try_build(
        episodes: &[EpisodeMetadata],
        xem: Option<&XemMapping>,
        fribb_cours: &[FribbEntry],
        canon_filler: Option<&CanonFillerMap>,
    ) -> Result<Self, ExtensionError> {
        Self::build_internal(episodes, xem, fribb_cours, canon_filler, true)
    }

    pub fn build(
        episodes: &[EpisodeMetadata],
        xem: Option<&XemMapping>,
        fribb_cours: &[FribbEntry],
        canon_filler: Option<&CanonFillerMap>,
    ) -> Self {
        Self::build_internal(episodes, xem, fribb_cours, canon_filler, false)
            .expect("non-strict AnimeEpisodeMap::build never fails")
    }

    pub fn build_for_cour(
        episodes: &[EpisodeMetadata],
        cour: &FribbEntry,
        xem: Option<&XemMapping>,
        canon_filler: Option<&CanonFillerMap>,
    ) -> Self {
        let mut sorted: Vec<&EpisodeMetadata> = episodes.iter().collect();
        sorted.sort_by_key(|e| (e.season_number, e.episode_number));

        let mut xem_by_tvdb: HashMap<(u32, u32), &XemRow> = HashMap::new();
        if let Some(mapping) = xem {
            for row in &mapping.rows {
                if let Some(tvdb) = row.tvdb {
                    xem_by_tvdb.insert((tvdb.season, tvdb.episode), row);
                }
            }
        }

        let target_season = cour.tvdb_season().unwrap_or(1);
        let offset = cour.tvdb_episode_offset();

        let mut seen_se: HashSet<(u32, u32)> = HashSet::with_capacity(sorted.len());
        let mut mapped = Vec::with_capacity(sorted.len());

        for ep in sorted {
            let (tvdb_season, tvdb_episode, cour_episode) = if ep.season_number == 0 {
                (0, ep.episode_number, None)
            } else {
                let cour_ep = ep.episode_number;
                (target_season, offset.saturating_add(cour_ep), Some(cour_ep))
            };
            if !seen_se.insert((tvdb_season, tvdb_episode)) {
                continue;
            }

            let xem_row = xem_by_tvdb.get(&(tvdb_season, tvdb_episode));
            let tvdb_abs = if tvdb_season > 0 {
                xem_row
                    .and_then(|r| r.tvdb)
                    .and_then(|c| c.absolute)
                    .or_else(|| {
                        (target_season == 1 && offset == 0)
                            .then(|| ep.absolute_number.or(cour_episode))
                            .flatten()
                    })
            } else {
                None
            };
            let scene_coord = xem_row.and_then(|r| r.scene);
            let (scene_season, scene_episode, scene_absolute) = if tvdb_season > 0 {
                (
                    scene_coord.map(|c| c.season),
                    scene_coord.map(|c| c.episode),
                    scene_coord.and_then(|c| c.absolute).or(cour_episode),
                )
            } else {
                (
                    scene_coord.map(|c| c.season),
                    scene_coord.map(|c| c.episode),
                    scene_coord.and_then(|c| c.absolute),
                )
            };

            let canon_status = canon_filler
                .and_then(|cf| cf.classify(tvdb_season, tvdb_episode, tvdb_abs))
                .unwrap_or(ep.canon_status);

            mapped.push(MappedEpisode {
                tvdb_season,
                tvdb_episode,
                tvdb_absolute: tvdb_abs,
                scene_season,
                scene_episode,
                scene_absolute,
                anidb_id: cour_episode.and(cour.anidb_id),
                anilist_id: cour_episode.and(cour.anilist_id),
                mal_id: cour_episode.and(cour.mal_id),
                cour_episode,
                name: ep.name.clone(),
                air_date: ep.air_date,
                canon_status,
            });
        }

        Self::from_mapped(mapped)
    }

    fn build_internal(
        episodes: &[EpisodeMetadata],
        xem: Option<&XemMapping>,
        fribb_cours: &[FribbEntry],
        canon_filler: Option<&CanonFillerMap>,
        strict: bool,
    ) -> Result<Self, ExtensionError> {
        let mut sorted: Vec<&EpisodeMetadata> = episodes.iter().collect();
        sorted.sort_by_key(|e| (e.season_number, e.episode_number));

        let mut seen_se: HashSet<(u32, u32)> = HashSet::with_capacity(sorted.len());
        let mut reserved_abs: HashSet<u32> = HashSet::new();
        let mut deduped: Vec<&EpisodeMetadata> = Vec::with_capacity(sorted.len());

        for ep in sorted {
            if !seen_se.insert((ep.season_number, ep.episode_number)) {
                if strict {
                    return Err(ExtensionError::InvalidInput {
                        message: format!(
                            "duplicate episode S{:02}E{:02} in metadata",
                            ep.season_number, ep.episode_number
                        ),
                    });
                }
                continue;
            }
            if ep.season_number > 0
                && let Some(abs) = ep.absolute_number
            {
                if abs == 0 {
                    if strict {
                        return Err(ExtensionError::InvalidInput {
                            message: format!(
                                "invalid absolute episode number 0 for S{:02}E{:02}",
                                ep.season_number, ep.episode_number
                            ),
                        });
                    }
                } else if !reserved_abs.insert(abs) && strict {
                    return Err(ExtensionError::InvalidInput {
                        message: format!("duplicate explicit absolute episode number {abs}"),
                    });
                }
            }
            deduped.push(ep);
        }

        let mut xem_by_tvdb: HashMap<(u32, u32), &XemRow> = HashMap::new();
        if let Some(mapping) = xem {
            for row in &mapping.rows {
                if let Some(tvdb) = row.tvdb {
                    xem_by_tvdb.insert((tvdb.season, tvdb.episode), row);
                }
            }
        }

        let mut cours_by_season: HashMap<u32, Vec<&FribbEntry>> = HashMap::new();
        for cour in fribb_cours {
            if let Some(season) = cour.tvdb_season() {
                cours_by_season.entry(season).or_default().push(cour);
            }
        }
        for list in cours_by_season.values_mut() {
            list.sort_by_key(|c| c.tvdb_episode_offset());
        }

        let mut mapped = Vec::with_capacity(deduped.len());
        let mut assigned_abs: HashSet<u32> = HashSet::with_capacity(deduped.len());
        let mut next_abs: u32 = 1;

        for ep in deduped {
            let tvdb_abs = if ep.season_number > 0 {
                let chosen = match ep.absolute_number {
                    Some(abs) if abs > 0 && assigned_abs.insert(abs) => abs,
                    _ => {
                        let mut candidate = if next_abs == 0 { 1 } else { next_abs };
                        while reserved_abs.contains(&candidate) || assigned_abs.contains(&candidate)
                        {
                            candidate = if candidate == u32::MAX {
                                1
                            } else {
                                candidate + 1
                            };
                        }
                        assigned_abs.insert(candidate);
                        candidate
                    }
                };
                next_abs = if chosen == u32::MAX { 1 } else { chosen + 1 };
                Some(chosen)
            } else {
                None
            };

            let xem_row = xem_by_tvdb.get(&(ep.season_number, ep.episode_number));
            let scene_coord = xem_row.and_then(|r| r.scene);
            let matched_cour = cours_by_season.get(&ep.season_number).and_then(|cours| {
                cours
                    .iter()
                    .rev()
                    .find(|c| ep.episode_number > c.tvdb_episode_offset())
                    .copied()
            });

            let cour_episode = matched_cour
                .map(|c| ep.episode_number.saturating_sub(c.tvdb_episode_offset()))
                .or_else(|| xem_row.and_then(|r| r.anidb).map(|a| a.episode));

            let canon_status = canon_filler
                .and_then(|cf| cf.classify(ep.season_number, ep.episode_number, tvdb_abs))
                .unwrap_or(ep.canon_status);

            mapped.push(MappedEpisode {
                tvdb_season: ep.season_number,
                tvdb_episode: ep.episode_number,
                tvdb_absolute: tvdb_abs,
                scene_season: scene_coord.map(|c| c.season),
                scene_episode: scene_coord.map(|c| c.episode),
                scene_absolute: scene_coord.and_then(|c| c.absolute),
                anidb_id: matched_cour.and_then(|c| c.anidb_id),
                anilist_id: matched_cour.and_then(|c| c.anilist_id),
                mal_id: matched_cour.and_then(|c| c.mal_id),
                cour_episode,
                name: ep.name.clone(),
                air_date: ep.air_date,
                canon_status,
            });
        }

        Ok(Self::from_mapped(mapped))
    }

    fn from_mapped(mapped: Vec<MappedEpisode>) -> Self {
        let mut by_tvdb_se = HashMap::new();
        let mut by_tvdb_abs = HashMap::new();
        let mut by_scene_se = HashMap::new();
        let mut by_scene_season_abs = HashMap::new();
        let mut scene_abs_counts: HashMap<u32, usize> = HashMap::new();
        let mut by_cour = HashMap::new();
        let mut seasons: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        let mut scene_seasons: BTreeMap<u32, Vec<usize>> = BTreeMap::new();

        for (idx, ep) in mapped.iter().enumerate() {
            by_tvdb_se.insert((ep.tvdb_season, ep.tvdb_episode), idx);
            if let Some(abs) = ep.tvdb_absolute {
                by_tvdb_abs.insert(abs, idx);
            }
            if let (Some(ss), Some(se)) = (ep.scene_season, ep.scene_episode) {
                by_scene_se.insert((ss, se), idx);
            }
            let effective_scene_season = ep.scene_season.unwrap_or(ep.tvdb_season);
            scene_seasons
                .entry(effective_scene_season)
                .or_default()
                .push(idx);
            if let Some(sabs) = ep.scene_absolute {
                *scene_abs_counts.entry(sabs).or_insert(0) += 1;
                if let Some(ss) = ep.scene_season {
                    by_scene_season_abs.insert((ss, sabs), idx);
                }
            }
            if let Some(cour_ep) = ep.cour_episode {
                if let Some(id) = ep.anidb_id {
                    by_cour.insert((CourId::AniDb { id }, cour_ep), idx);
                }
                if let Some(id) = ep.anilist_id {
                    by_cour.insert((CourId::AniList { id }, cour_ep), idx);
                }
                if let Some(id) = ep.mal_id {
                    by_cour.insert((CourId::Mal { id }, cour_ep), idx);
                }
            }
            seasons.entry(ep.tvdb_season).or_default().push(idx);
        }

        let mut by_unique_scene_abs = HashMap::new();
        for (idx, ep) in mapped.iter().enumerate() {
            if let Some(sabs) = ep.scene_absolute
                && scene_abs_counts.get(&sabs) == Some(&1)
            {
                by_unique_scene_abs.insert(sabs, idx);
            }
        }

        Self {
            episodes: mapped,
            by_tvdb_se,
            by_tvdb_abs,
            by_scene_se,
            by_scene_season_abs,
            by_unique_scene_abs,
            by_cour,
            seasons,
            scene_seasons,
        }
    }

    pub fn from_title(title: &TitleMetadata) -> Self {
        Self::build(&title.episodes, None, &[], None)
    }

    pub fn episodes(&self) -> &[MappedEpisode] {
        &self.episodes
    }

    pub fn regular_episodes(&self) -> impl Iterator<Item = &MappedEpisode> {
        self.episodes.iter().filter(|ep| ep.tvdb_season > 0)
    }

    pub fn regular_ordinal(&self, season: u32, episode: u32) -> Option<u32> {
        if season == 0 {
            return None;
        }
        let target_idx = *self.by_tvdb_se.get(&(season, episode))?;
        let ordinal = self
            .episodes
            .iter()
            .take(target_idx + 1)
            .filter(|ep| ep.tvdb_season > 0)
            .count();
        u32::try_from(ordinal).ok()
    }

    pub fn season_numbers(&self) -> Vec<u32> {
        self.seasons.keys().copied().collect()
    }

    pub fn scene_season_numbers(&self) -> Vec<u32> {
        let mut all: BTreeMap<u32, ()> = BTreeMap::new();
        for &s in self.seasons.keys() {
            all.insert(s, ());
        }
        for &s in self.scene_seasons.keys() {
            all.insert(s, ());
        }
        all.into_keys().collect()
    }

    pub fn season_episodes(&self, season: u32) -> Vec<&MappedEpisode> {
        self.seasons
            .get(&season)
            .map(|indices| indices.iter().map(|&i| &self.episodes[i]).collect())
            .unwrap_or_default()
    }

    pub fn scene_season_episodes(&self, season: u32) -> Vec<&MappedEpisode> {
        self.scene_seasons
            .get(&season)
            .or_else(|| self.seasons.get(&season))
            .map(|indices| indices.iter().map(|&i| &self.episodes[i]).collect())
            .unwrap_or_default()
    }

    pub fn is_single_cour(&self) -> bool {
        let mut cour_key: Option<(Option<u64>, Option<u64>, Option<u64>)> = None;
        for ep in self.regular_episodes() {
            if ep.cour_episode.is_none()
                || (ep.anidb_id.is_none() && ep.anilist_id.is_none() && ep.mal_id.is_none())
            {
                return false;
            }
            let key = (ep.anidb_id, ep.anilist_id, ep.mal_id);
            match cour_key {
                None => cour_key = Some(key),
                Some(prev) if prev == key => {}
                Some(_) => return false,
            }
        }
        cour_key.is_some()
    }

    pub fn absolute_to_seasonal(&self, absolute: u32) -> Option<&MappedEpisode> {
        self.by_tvdb_abs
            .get(&absolute)
            .map(|&idx| &self.episodes[idx])
    }

    pub fn seasonal_to_absolute(&self, season: u32, episode: u32) -> Option<u32> {
        self.by_tvdb_se
            .get(&(season, episode))
            .and_then(|&idx| self.episodes[idx].tvdb_absolute)
    }

    pub fn tvdb_episode(&self, season: u32, episode: u32) -> Option<&MappedEpisode> {
        self.by_tvdb_se
            .get(&(season, episode))
            .map(|&idx| &self.episodes[idx])
    }

    pub fn scene_seasonal_to_tvdb(
        &self,
        scene_season: u32,
        scene_episode: u32,
    ) -> Option<&MappedEpisode> {
        self.by_scene_se
            .get(&(scene_season, scene_episode))
            .or_else(|| self.by_tvdb_se.get(&(scene_season, scene_episode)))
            .map(|&idx| &self.episodes[idx])
    }

    pub fn scene_absolute_to_tvdb(
        &self,
        scene_season: Option<u32>,
        absolute: u32,
    ) -> Option<&MappedEpisode> {
        if let Some(ss) = scene_season {
            if let Some(&idx) = self.by_scene_season_abs.get(&(ss, absolute)) {
                return Some(&self.episodes[idx]);
            }
            if let Some(&idx) = self.by_scene_se.get(&(ss, absolute)) {
                return Some(&self.episodes[idx]);
            }
            if self.is_single_cour() {
                let season_matches_cour = self
                    .regular_episodes()
                    .any(|ep| ep.tvdb_season == ss || ep.scene_season == Some(ss));
                if !season_matches_cour {
                    return None;
                }
            }
        }
        if let Some(&idx) = self.by_tvdb_abs.get(&absolute) {
            return Some(&self.episodes[idx]);
        }
        if let Some(&idx) = self.by_unique_scene_abs.get(&absolute) {
            return Some(&self.episodes[idx]);
        }
        if self.is_single_cour() {
            return self
                .regular_episodes()
                .find(|ep| ep.cour_episode == Some(absolute));
        }
        None
    }

    pub fn cour_to_tvdb(&self, cour: CourId, cour_episode: u32) -> Option<&MappedEpisode> {
        self.by_cour
            .get(&(cour, cour_episode))
            .map(|&idx| &self.episodes[idx])
    }

    pub fn tvdb_to_cour(&self, season: u32, episode: u32) -> Option<CourEpisodeRef> {
        let ep = self.tvdb_episode(season, episode)?;
        let cour_episode = ep.cour_episode?;
        if ep.anidb_id.is_none() && ep.anilist_id.is_none() && ep.mal_id.is_none() {
            return None;
        }
        Some(CourEpisodeRef {
            anidb_id: ep.anidb_id,
            anilist_id: ep.anilist_id,
            mal_id: ep.mal_id,
            cour_episode,
        })
    }

    pub fn resolve_release(&self, release: &ParsedRelease) -> ResolvedReleaseEpisodes {
        let mut out = ResolvedReleaseEpisodes::default();

        let pack_seasons = requested_pack_seasons(release);
        if !pack_seasons.is_empty() {
            let mut seen = HashSet::new();
            for season in pack_seasons {
                let eps = self.scene_season_episodes(season);
                if eps.is_empty() {
                    out.unmatched.push(UnmatchedEpisodeRef::Season { season });
                } else {
                    for ep in eps {
                        if seen.insert((ep.tvdb_season, ep.tvdb_episode)) {
                            out.episodes.push(ep.clone());
                        }
                    }
                }
            }
            return out;
        }

        if !release.absolute_episodes.is_empty() {
            let season_hint = release.season.filter(|&s| s > 0);
            for &abs in &release.absolute_episodes {
                if let Some(ep) = self.scene_absolute_to_tvdb(season_hint, abs) {
                    out.episodes.push(ep.clone());
                } else {
                    out.unmatched.push(UnmatchedEpisodeRef::Absolute {
                        season: season_hint,
                        episode: abs,
                    });
                }
            }
            return out;
        }

        if let Some(season) = release.season {
            for &episode in &release.episodes {
                if let Some(ep) = self.scene_seasonal_to_tvdb(season, episode) {
                    out.episodes.push(ep.clone());
                } else {
                    out.unmatched
                        .push(UnmatchedEpisodeRef::Seasonal { season, episode });
                }
            }
        }

        out
    }
}
