use std::fmt;

use chrono::{DateTime, NaiveDate, Utc};
use rustarrr_domain::{MediaKind, ParsedRelease, TitleMetadata};
use serde::{Deserialize, Serialize};

use crate::anime::{AnimeEpisodeMap, MappedEpisode, requested_pack_seasons};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeListCompleteness {
    Complete,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum AiredGuardRejection {
    EpisodeExceedsAiredCount {
        season: Option<u32>,
        requested_episode: u32,
        aired_count: u32,
        is_absolute: bool,
    },
    EpisodeNotYetAired {
        season: u32,
        episode: u32,
        absolute_episode: Option<u32>,
        air_date: NaiveDate,
        as_of: NaiveDate,
        aired_count: u32,
    },
    EpisodeMissingAirDate {
        season: u32,
        episode: u32,
        absolute_episode: Option<u32>,
        aired_count: u32,
    },
    SeasonNotFullyAired {
        season: u32,
        total_episodes: u32,
        aired_count: u32,
    },
    SeasonNotFound {
        season: u32,
        aired_seasons: Vec<u32>,
    },
}

impl fmt::Display for AiredGuardRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EpisodeExceedsAiredCount {
                season,
                requested_episode,
                aired_count,
                is_absolute,
            } => {
                if *is_absolute {
                    write!(
                        f,
                        "absolute episode {requested_episode} exceeds metadata aired episode count ({aired_count})"
                    )
                } else {
                    match season {
                        Some(0) => write!(
                            f,
                            "special S00E{requested_episode:02} exceeds aired specials count ({aired_count})"
                        ),
                        Some(s) => write!(
                            f,
                            "episode S{s:02}E{requested_episode:02} exceeds season aired count ({aired_count})"
                        ),
                        None => write!(
                            f,
                            "episode {requested_episode} exceeds metadata aired episode count ({aired_count})"
                        ),
                    }
                }
            }
            Self::EpisodeNotYetAired {
                season,
                episode,
                air_date,
                as_of,
                aired_count,
                ..
            } => write!(
                f,
                "S{season:02}E{episode:02} airs on {air_date} (after {as_of}); aired count is {aired_count}"
            ),
            Self::EpisodeMissingAirDate {
                season,
                episode,
                aired_count,
                ..
            } => write!(
                f,
                "S{season:02}E{episode:02} has no confirmed air date; aired count is {aired_count}"
            ),
            Self::SeasonNotFullyAired {
                season,
                total_episodes,
                aired_count,
            } => write!(
                f,
                "season {season} pack requires {total_episodes} episodes but only {aired_count} have aired"
            ),
            Self::SeasonNotFound {
                season,
                aired_seasons,
            } => write!(
                f,
                "season {season} has no aired episodes in metadata (aired seasons: {aired_seasons:?})"
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiredGuardDecision {
    pub allowed: bool,
    pub aired_episode_count: Option<u32>,
    pub rejections: Vec<AiredGuardRejection>,
}

impl AiredGuardDecision {
    pub fn allow(aired_episode_count: Option<u32>) -> Self {
        Self {
            allowed: true,
            aired_episode_count,
            rejections: Vec::new(),
        }
    }

    pub fn reject(aired_episode_count: Option<u32>, rejections: Vec<AiredGuardRejection>) -> Self {
        Self {
            allowed: false,
            aired_episode_count,
            rejections,
        }
    }
}

fn count_aired_in_season(map: &AnimeEpisodeMap, season: u32, today: NaiveDate) -> u32 {
    map.season_episodes(season)
        .into_iter()
        .filter(|ep| ep.air_date.is_some_and(|d| d <= today))
        .count() as u32
}

fn count_aired_in_scene_season(map: &AnimeEpisodeMap, season: u32, today: NaiveDate) -> u32 {
    map.scene_season_episodes(season)
        .into_iter()
        .filter(|ep| ep.air_date.is_some_and(|d| d <= today))
        .count() as u32
}

pub fn infer_episode_list_completeness(
    map: &AnimeEpisodeMap,
    title: &TitleMetadata,
) -> EpisodeListCompleteness {
    let regular_total = map.regular_episodes().count() as u32;
    if regular_total == 0 {
        return EpisodeListCompleteness::Partial;
    }
    if title
        .aired_episode_count
        .is_some_and(|authoritative| authoritative > regular_total)
    {
        return EpisodeListCompleteness::Partial;
    }
    if map.is_single_cour() {
        let mut cour_eps: Vec<u32> = map
            .regular_episodes()
            .filter_map(|ep| ep.cour_episode)
            .collect();
        cour_eps.sort_unstable();
        if cour_eps.first() != Some(&1) || cour_eps.last() != Some(&(cour_eps.len() as u32)) {
            return EpisodeListCompleteness::Partial;
        }
        return EpisodeListCompleteness::Complete;
    }
    for season in map.season_numbers().into_iter().filter(|&s| s > 0) {
        let eps = map.season_episodes(season);
        let Some(first) = eps.first() else {
            continue;
        };
        let Some(last) = eps.last() else {
            continue;
        };
        if first.tvdb_episode != 1 || last.tvdb_episode != eps.len() as u32 {
            return EpisodeListCompleteness::Partial;
        }
    }
    EpisodeListCompleteness::Complete
}

fn aired_regular_count(
    map: &AnimeEpisodeMap,
    title: &TitleMetadata,
    completeness: EpisodeListCompleteness,
    today: NaiveDate,
) -> Option<u32> {
    let regular_total = map.regular_episodes().count() as u32;
    if regular_total == 0 {
        return title.aired_episode_count;
    }
    let computed = map
        .regular_episodes()
        .filter(|ep| ep.air_date.is_some_and(|d| d <= today))
        .count() as u32;
    match completeness {
        EpisodeListCompleteness::Partial => title.aired_episode_count.or(Some(computed)),
        EpisodeListCompleteness::Complete => Some(match title.aired_episode_count {
            Some(authoritative) => computed.min(authoritative),
            None => computed,
        }),
    }
}

fn episode_rank(
    map: &AnimeEpisodeMap,
    ep: &MappedEpisode,
    completeness: EpisodeListCompleteness,
) -> Option<u32> {
    if map.is_single_cour() {
        return ep.cour_episode;
    }
    match completeness {
        EpisodeListCompleteness::Complete => map.regular_ordinal(ep.tvdb_season, ep.tvdb_episode),
        EpisodeListCompleteness::Partial => ep.tvdb_absolute.or(Some(ep.tvdb_episode)),
    }
}

fn check_mapped_episode(
    map: &AnimeEpisodeMap,
    ep: &MappedEpisode,
    today: NaiveDate,
    season_aired: u32,
    total_aired: Option<u32>,
    completeness: EpisodeListCompleteness,
    is_absolute_request: bool,
) -> Option<AiredGuardRejection> {
    let effective_aired = if ep.tvdb_season == 0 {
        season_aired
    } else if is_absolute_request || completeness == EpisodeListCompleteness::Partial {
        total_aired.unwrap_or(season_aired)
    } else {
        season_aired
    };

    match ep.air_date {
        Some(air_date) if air_date > today => {
            return Some(AiredGuardRejection::EpisodeNotYetAired {
                season: ep.tvdb_season,
                episode: ep.tvdb_episode,
                absolute_episode: ep.tvdb_absolute,
                air_date,
                as_of: today,
                aired_count: effective_aired,
            });
        }
        None => {
            return Some(AiredGuardRejection::EpisodeMissingAirDate {
                season: ep.tvdb_season,
                episode: ep.tvdb_episode,
                absolute_episode: ep.tvdb_absolute,
                aired_count: effective_aired,
            });
        }
        Some(_) => {}
    }

    if ep.tvdb_season > 0
        && let Some(total_cap) = total_aired
        && let Some(position) = episode_rank(map, ep, completeness)
        && position > total_cap
    {
        return Some(AiredGuardRejection::EpisodeExceedsAiredCount {
            season: Some(ep.tvdb_season),
            requested_episode: ep.tvdb_absolute.unwrap_or(position),
            aired_count: total_cap,
            is_absolute: true,
        });
    }

    None
}

pub fn evaluate_aired_guard(
    release: &ParsedRelease,
    title: &TitleMetadata,
    anime_map: Option<&AnimeEpisodeMap>,
    now: DateTime<Utc>,
) -> AiredGuardDecision {
    let owned_map;
    let map = match anime_map {
        Some(m) => m,
        None => {
            owned_map = AnimeEpisodeMap::from_title(title);
            &owned_map
        }
    };
    let completeness = infer_episode_list_completeness(map, title);
    evaluate_aired_guard_with_completeness(release, title, Some(map), completeness, now)
}

pub fn evaluate_aired_guard_with_completeness(
    release: &ParsedRelease,
    title: &TitleMetadata,
    anime_map: Option<&AnimeEpisodeMap>,
    completeness: EpisodeListCompleteness,
    now: DateTime<Utc>,
) -> AiredGuardDecision {
    if title.kind == MediaKind::Movie {
        return AiredGuardDecision::allow(None);
    }

    let owned_map;
    let map = match anime_map {
        Some(m) => m,
        None => {
            owned_map = AnimeEpisodeMap::from_title(title);
            &owned_map
        }
    };

    let today = now.date_naive();
    let total_aired = aired_regular_count(map, title, completeness, today);
    let has_regular_episodes = map.regular_episodes().next().is_some();
    let has_specials = !map.season_episodes(0).is_empty();

    if !has_regular_episodes && !has_specials && total_aired.is_none() {
        return AiredGuardDecision::allow(None);
    }

    let mut rejections = Vec::new();
    let pack_seasons = requested_pack_seasons(release);

    if !pack_seasons.is_empty() {
        let aired_seasons: Vec<u32> = map
            .scene_season_numbers()
            .into_iter()
            .filter(|&s| s > 0 && count_aired_in_scene_season(map, s, today) > 0)
            .collect();

        for season in pack_seasons {
            if season > 0 && !has_regular_episodes {
                if total_aired == Some(0) {
                    rejections.push(AiredGuardRejection::SeasonNotFound {
                        season,
                        aired_seasons: Vec::new(),
                    });
                }
                continue;
            }
            let eps = map.scene_season_episodes(season);
            if eps.is_empty() {
                if completeness == EpisodeListCompleteness::Complete || total_aired == Some(0) {
                    rejections.push(AiredGuardRejection::SeasonNotFound {
                        season,
                        aired_seasons: aired_seasons.clone(),
                    });
                }
                continue;
            }
            let season_aired = count_aired_in_scene_season(map, season, today);
            let total_in_season = eps.len() as u32;
            let cap_violation = if season > 0
                && let Some(cap) = total_aired
            {
                eps.iter()
                    .filter_map(|e| episode_rank(map, e, completeness))
                    .filter(|&pos| pos > cap)
                    .max()
                    .map(|max_pos| (max_pos, cap))
            } else {
                None
            };
            if season_aired == 0 {
                rejections.push(AiredGuardRejection::SeasonNotFound {
                    season,
                    aired_seasons: aired_seasons.clone(),
                });
            } else if season_aired < total_in_season {
                rejections.push(AiredGuardRejection::SeasonNotFullyAired {
                    season,
                    total_episodes: total_in_season,
                    aired_count: season_aired,
                });
            } else if let Some((requested_episode, aired_count)) = cap_violation {
                rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                    season: Some(season),
                    requested_episode,
                    aired_count,
                    is_absolute: true,
                });
            }
        }

        return if rejections.is_empty() {
            AiredGuardDecision::allow(total_aired)
        } else {
            AiredGuardDecision::reject(total_aired, rejections)
        };
    }

    if !release.absolute_episodes.is_empty() {
        let season_hint = release.season.filter(|&s| s > 0);
        for &abs in &release.absolute_episodes {
            if let Some(ep) = map.scene_absolute_to_tvdb(season_hint, abs) {
                let season_aired = count_aired_in_season(map, ep.tvdb_season, today);
                if let Some(rej) = check_mapped_episode(
                    map,
                    ep,
                    today,
                    season_aired,
                    total_aired,
                    completeness,
                    true,
                ) {
                    rejections.push(rej);
                }
            } else if completeness == EpisodeListCompleteness::Partial {
                if let Some(aired) = total_aired
                    && (abs == 0 || abs > aired)
                {
                    rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                        season: season_hint,
                        requested_episode: abs,
                        aired_count: aired,
                        is_absolute: true,
                    });
                }
            } else {
                rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                    season: season_hint,
                    requested_episode: abs,
                    aired_count: total_aired.unwrap_or(0),
                    is_absolute: true,
                });
            }
        }

        return if rejections.is_empty() {
            AiredGuardDecision::allow(total_aired)
        } else {
            AiredGuardDecision::reject(total_aired, rejections)
        };
    }

    if let Some(season) = release.season {
        for &episode in &release.episodes {
            if season == 0 {
                if has_specials {
                    if let Some(ep) = map.scene_seasonal_to_tvdb(0, episode) {
                        let season_aired = count_aired_in_season(map, 0, today);
                        if let Some(rej) = check_mapped_episode(
                            map,
                            ep,
                            today,
                            season_aired,
                            total_aired,
                            completeness,
                            false,
                        ) {
                            rejections.push(rej);
                        }
                    } else {
                        rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                            season: Some(0),
                            requested_episode: episode,
                            aired_count: count_aired_in_season(map, 0, today),
                            is_absolute: false,
                        });
                    }
                } else if total_aired.is_some() {
                    rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                        season: Some(0),
                        requested_episode: episode,
                        aired_count: 0,
                        is_absolute: false,
                    });
                }
                continue;
            }

            if let Some(ep) = map.scene_seasonal_to_tvdb(season, episode) {
                let season_aired = count_aired_in_season(map, ep.tvdb_season, today);
                if let Some(rej) = check_mapped_episode(
                    map,
                    ep,
                    today,
                    season_aired,
                    total_aired,
                    completeness,
                    false,
                ) {
                    rejections.push(rej);
                }
            } else if completeness == EpisodeListCompleteness::Partial {
                if let Some(aired) = total_aired
                    && (episode == 0 || episode > aired)
                {
                    rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                        season: Some(season),
                        requested_episode: episode,
                        aired_count: aired,
                        is_absolute: false,
                    });
                }
            } else {
                rejections.push(AiredGuardRejection::EpisodeExceedsAiredCount {
                    season: Some(season),
                    requested_episode: episode,
                    aired_count: count_aired_in_season(map, season, today),
                    is_absolute: false,
                });
            }
        }
    }

    if rejections.is_empty() {
        AiredGuardDecision::allow(total_aired)
    } else {
        AiredGuardDecision::reject(total_aired, rejections)
    }
}
