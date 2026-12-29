use std::sync::LazyLock;

use regex::Regex;
use rustarrr_domain::ReleaseType;

pub struct EpisodeMatch {
    pub title_end: usize,
    pub meta_start: usize,
    pub season: Option<u32>,
    pub seasons: Vec<u32>,
    pub episodes: Vec<u32>,
    pub absolute_episodes: Vec<u32>,
    pub release_type: ReleaseType,
    pub anime_version: u8,
}

static RE_SXXEXX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])S(?P<season>\d{1,2})[\s._-]?E(?P<ep>\d{1,3})(?P<rest>(?:[\s._-]?E\d{1,3}|-E?\d{1,3})*)(?:$|[\s._\-\)\]\(\[])").unwrap()
});
static RE_EP_PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:(?P<dash>-)E?(?P<rep>\d{1,3})|E(?P<sep>\d{1,3}))").unwrap()
});

static RE_NXNN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(?P<season>\d{1,2})x(?P<ep>\d{1,3})(?:-(?P<end>\d{1,3}))?(?:$|[\s._\-\)\]])").unwrap()
});

static RE_SEASON_PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[\s._\-\(\[])S(?P<season>\d{1,2})[\s._-]+Part[\s._-]*\d+(?:$|[\s._\-\)\]])",
    )
    .unwrap()
});

static RE_ANIME_SEASON_DASH_EP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(?:(?P<ord>\d{1,2})(?:st|nd|rd|th)[\s._]+Season|Season[\s._]+(?P<sn>\d{1,2})|S(?P<s_short>\d{1,2}))\s*-\s+(?P<ep>\d{1,4})(?:v(?P<ver>\d))?(?:-(?P<end>\d{1,4}))?(?:\s*[\[\(]|\s+(?:1080|720|480|2160|x264|x265|hevc|avc|bd|web)|$)").unwrap()
});

static RE_SEASON_PACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(?:S(?P<s1>\d{1,2})(?:-S?(?P<s1_end>\d{1,2}))?|Season[\s._]+(?P<s2>\d{1,2})(?:-(?P<s2_end>\d{1,2}))?)(?:$|[\s._\-\)\]\(\[])").unwrap()
});

static RE_DAILY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s._\-])(?P<y>(?:19|20)\d{2})[.\-\s](?P<m>0[1-9]|1[0-2])[.\-\s](?P<d>0[1-9]|[12]\d|3[01])(?:$|[\s._\-])").unwrap()
});

static RE_ANIME_DASH_EP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s-\s+(?P<ep>\d{1,4})(?:v(?P<ver>\d))?(?:-(?P<end>\d{1,4}))?(?:\s*[\[\(]|\s+(?:1080|720|480|2160|x264|x265|hevc|avc|bd|web)|$)").unwrap()
});

static RE_ANIME_SPACE_EP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\(\d{4}\)|\s)\s*(?P<ep>\d{1,4})(?:v(?P<ver>\d))?\s*[\[\(]").unwrap()
});

static RE_VOL_RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bvol[\s._-]+(?P<start>\d{1,3})-(?P<end>\d{1,3})\b").unwrap()
});

pub fn parse_episode(body: &str, has_leading_group: bool) -> Option<EpisodeMatch> {
    if let Some(caps) = RE_SXXEXX.captures(body) {
        let m = caps.get(0)?;
        let season: u32 = caps["season"].parse().ok()?;
        let first_ep: u32 = caps["ep"].parse().ok()?;
        let rest = &caps["rest"];
        let mut episodes = vec![first_ep];
        let mut last_ep = first_ep;

        for part in RE_EP_PART.captures_iter(rest) {
            if let Some(rep_m) = part.name("rep") {
                if let Ok(end_ep) = rep_m.as_str().parse::<u32>() {
                    if end_ep > last_ep && end_ep - last_ep <= 100 {
                        episodes.extend((last_ep + 1)..=end_ep);
                    } else {
                        episodes.push(end_ep);
                    }
                    last_ep = end_ep;
                }
            } else if let Some(sep_m) = part.name("sep")
                && let Ok(ep) = sep_m.as_str().parse::<u32>()
            {
                episodes.push(ep);
                last_ep = ep;
            }
        }
        episodes.sort_unstable();
        episodes.dedup();
        let release_type = if episodes.len() > 1 {
            ReleaseType::MultiEpisode
        } else {
            ReleaseType::SingleEpisode
        };
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: m.end(),
            season: Some(season),
            seasons: vec![season],
            episodes,
            absolute_episodes: Vec::new(),
            release_type,
            anime_version: 1,
        });
    }

    if let Some(caps) = RE_NXNN.captures(body) {
        let m = caps.get(0)?;
        let season: u32 = caps["season"].parse().ok()?;
        let first_ep: u32 = caps["ep"].parse().ok()?;
        let mut episodes = vec![first_ep];
        if let Some(end_m) = caps.name("end")
            && let Ok(end_ep) = end_m.as_str().parse::<u32>()
            && end_ep > first_ep
            && end_ep - first_ep <= 100
        {
            episodes.extend((first_ep + 1)..=end_ep);
        }
        let release_type = if episodes.len() > 1 {
            ReleaseType::MultiEpisode
        } else {
            ReleaseType::SingleEpisode
        };
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: m.end(),
            season: Some(season),
            seasons: vec![season],
            episodes,
            absolute_episodes: Vec::new(),
            release_type,
            anime_version: 1,
        });
    }

    if let Some(caps) = RE_SEASON_PART.captures(body) {
        let m = caps.get(0)?;
        let season: u32 = caps["season"].parse().ok()?;
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: m.end(),
            season: Some(season),
            seasons: vec![season],
            episodes: Vec::new(),
            absolute_episodes: Vec::new(),
            release_type: ReleaseType::Unknown,
            anime_version: 1,
        });
    }

    if let Some(caps) = RE_DAILY.captures(body) {
        let m = caps.get(0)?;
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: m.end(),
            season: None,
            seasons: Vec::new(),
            episodes: Vec::new(),
            absolute_episodes: Vec::new(),
            release_type: ReleaseType::Unknown,
            anime_version: 1,
        });
    }

    if let Some(caps) = RE_ANIME_SEASON_DASH_EP.captures(body) {
        let m = caps.get(0)?;
        let season_str = caps
            .name("ord")
            .or_else(|| caps.name("sn"))
            .or_else(|| caps.name("s_short"))?
            .as_str();
        let season: u32 = season_str.parse().ok()?;
        let first_ep: u32 = caps["ep"].parse().ok()?;
        if season > 0 && !(1900..=2099).contains(&first_ep) {
            let ver: u8 = caps
                .name("ver")
                .and_then(|v| v.as_str().parse().ok())
                .unwrap_or(1);
            let mut episodes = vec![first_ep];
            if let Some(end_m) = caps.name("end")
                && let Ok(end_ep) = end_m.as_str().parse::<u32>()
                && end_ep > first_ep
                && end_ep - first_ep <= 100
            {
                episodes.extend((first_ep + 1)..=end_ep);
            }
            let release_type = if episodes.len() > 1 {
                ReleaseType::MultiEpisode
            } else {
                ReleaseType::SingleEpisode
            };
            let ep_end = caps
                .name("end")
                .or_else(|| caps.name("ver"))
                .or_else(|| caps.name("ep"))
                .map_or(m.end(), |x| x.end());
            return Some(EpisodeMatch {
                title_end: m.start(),
                meta_start: ep_end,
                season: Some(season),
                seasons: vec![season],
                episodes,
                absolute_episodes: Vec::new(),
                release_type,
                anime_version: ver,
            });
        }
    }

    if let Some(caps) = RE_SEASON_PACK.captures(body) {
        let m = caps.get(0)?;
        let season_str = caps.name("s1").or_else(|| caps.name("s2"))?.as_str();
        let season: u32 = season_str.parse().ok()?;
        let end_season = caps
            .name("s1_end")
            .or_else(|| caps.name("s2_end"))
            .and_then(|e| e.as_str().parse::<u32>().ok())
            .filter(|&e| e > season);
        let seasons = match end_season {
            Some(end) => (season..=end).collect(),
            None => vec![season],
        };
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: m.end(),
            season: Some(season),
            seasons,
            episodes: Vec::new(),
            absolute_episodes: Vec::new(),
            release_type: ReleaseType::SeasonPack,
            anime_version: 1,
        });
    }

    if let Some(caps) = RE_ANIME_DASH_EP.captures(body) {
        let m = caps.get(0)?;
        let first_ep: u32 = caps["ep"].parse().ok()?;
        let ver: u8 = caps
            .name("ver")
            .and_then(|v| v.as_str().parse().ok())
            .unwrap_or(1);
        let mut abs_eps = vec![first_ep];
        if let Some(end_m) = caps.name("end")
            && let Ok(end_ep) = end_m.as_str().parse::<u32>()
            && end_ep > first_ep
            && end_ep - first_ep <= 200
        {
            abs_eps.extend((first_ep + 1)..=end_ep);
        }
        let release_type = if abs_eps.len() > 1 {
            ReleaseType::MultiEpisode
        } else {
            ReleaseType::SingleEpisode
        };
        let ep_end = caps
            .name("end")
            .or_else(|| caps.name("ver"))
            .or_else(|| caps.name("ep"))
            .map_or(m.end(), |x| x.end());
        return Some(EpisodeMatch {
            title_end: m.start(),
            meta_start: ep_end,
            season: None,
            seasons: Vec::new(),
            episodes: Vec::new(),
            absolute_episodes: abs_eps,
            release_type,
            anime_version: ver,
        });
    }

    if has_leading_group && let Some(caps) = RE_ANIME_SPACE_EP.captures(body) {
        let ep_m = caps.name("ep")?;
        let ep: u32 = ep_m.as_str().parse().ok()?;
        let ver: u8 = caps
            .name("ver")
            .and_then(|v| v.as_str().parse().ok())
            .unwrap_or(1);
        if !(1900..=2099).contains(&ep) {
            let ep_end = caps.name("ver").map_or(ep_m.end(), |v| v.end());
            return Some(EpisodeMatch {
                title_end: ep_m.start(),
                meta_start: ep_end,
                season: None,
                seasons: Vec::new(),
                episodes: Vec::new(),
                absolute_episodes: vec![ep],
                release_type: ReleaseType::SingleEpisode,
                anime_version: ver,
            });
        }
    }

    if let Some(caps) = RE_VOL_RANGE.captures(body) {
        let start_m = caps.name("start")?;
        let start: u32 = start_m.as_str().parse().ok()?;
        let end: u32 = caps["end"].parse().ok()?;
        if end > start && end - start <= 100 {
            let abs_eps: Vec<u32> = (start..=end).collect();
            return Some(EpisodeMatch {
                title_end: start_m.start(),
                meta_start: caps.get(0)?.end(),
                season: None,
                seasons: Vec::new(),
                episodes: Vec::new(),
                absolute_episodes: abs_eps,
                release_type: ReleaseType::MultiEpisode,
                anime_version: 1,
            });
        }
    }

    None
}
