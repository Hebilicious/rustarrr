pub mod anidb;
pub mod anilist;
pub mod mal;
pub mod radarr_proxy;
pub mod skyhook;
pub mod tmdb;
pub mod tvdb;

use chrono::{DateTime, NaiveDate, Utc};
use rustarrr_domain::EpisodeMetadata;

pub use anidb::{AniDbConfig, AniDbProvider};
pub use anilist::{AniListConfig, AniListProvider};
pub use mal::{MalConfig, MalProvider};
pub use radarr_proxy::{RadarrProxyConfig, RadarrProxyProvider};
pub use skyhook::{SkyHookConfig, SkyHookProvider};
pub use tmdb::{TmdbAuth, TmdbConfig, TmdbProvider};
pub use tvdb::{TvdbConfig, TvdbProvider};

pub(crate) fn parse_date_ymd(raw: Option<&str>) -> Option<NaiveDate> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(date) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return Some(date);
    }
    if text.len() >= 10
        && let Ok(date) = NaiveDate::parse_from_str(&text[..10], "%Y-%m-%d")
    {
        return Some(date);
    }
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|dt| dt.date_naive())
}

pub(crate) fn parse_year_from_str(raw: Option<&str>) -> Option<u16> {
    let text = raw?.trim();
    if text.len() < 4 {
        return None;
    }
    text[..4].parse::<u16>().ok()
}

pub(crate) fn compute_aired_episode_count(
    episodes: &[EpisodeMetadata],
    as_of: NaiveDate,
) -> Option<u32> {
    let regular: Vec<&EpisodeMetadata> =
        episodes.iter().filter(|ep| ep.season_number > 0).collect();
    if regular.is_empty() {
        return None;
    }
    let count = regular
        .iter()
        .filter(|ep| ep.air_date.is_some_and(|d| d <= as_of))
        .count();
    u32::try_from(count).ok()
}

pub(crate) fn dedup_strings(items: Vec<String>, exclude: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(exclude) {
            continue;
        }
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_owned());
        }
    }
    out
}

pub(crate) fn today_utc() -> NaiveDate {
    Utc::now().date_naive()
}
