mod edition;
mod episode;
mod group;
mod language;
mod media_info;
mod quality;
mod title;

use rustarrr_domain::ReleaseType;
pub use rustarrr_domain::{MediaKind, ParsedRelease};

pub fn parse_release(raw_title: &str, kind: MediaKind) -> ParsedRelease {
    match kind {
        MediaKind::Movie => parse_movie(raw_title),
        MediaKind::Series | MediaKind::Anime => parse_series_or_anime(raw_title, kind),
    }
}

fn parse_movie(raw_title: &str) -> ParsedRelease {
    let ty = title::parse_movie_title_year(raw_title);
    let meta = raw_title.get(ty.meta_start..).unwrap_or("");
    let qual = quality::parse_quality(meta, MediaKind::Movie, 1);
    let info = media_info::parse_media_info(meta);
    let release_group = group::extract_release_group(raw_title, meta, MediaKind::Movie, None);
    let languages = language::parse_languages(meta);
    let edition = edition::parse_edition(meta);

    ParsedRelease {
        raw_title: raw_title.to_owned(),
        title: ty.title,
        year: ty.year,
        season: None,
        seasons: Vec::new(),
        episodes: Vec::new(),
        absolute_episodes: Vec::new(),
        release_type: ReleaseType::Movie,
        quality: qual,
        video_codec: info.video_codec,
        hdr: info.hdr,
        audio_codec: info.audio_codec,
        audio_channels: info.audio_channels,
        release_group,
        languages,
        edition,
    }
}

fn parse_series_or_anime(raw_title: &str, kind: MediaKind) -> ParsedRelease {
    let (leading_group, body) = group::extract_leading_group(raw_title);
    let Some(ep) = episode::parse_episode(body, leading_group.is_some()) else {
        return ParsedRelease {
            raw_title: raw_title.to_owned(),
            ..ParsedRelease::default()
        };
    };

    let raw_series_title = body.get(..ep.title_end).unwrap_or("");
    let (series_title, year) = title::clean_series_title_and_year(raw_series_title);
    let meta = body.get(ep.meta_start..).unwrap_or("");

    let qual = quality::parse_quality(meta, kind, ep.anime_version);
    let info = media_info::parse_media_info(meta);
    let release_group = group::extract_release_group(raw_title, meta, kind, leading_group);
    let languages = language::parse_languages(meta);

    ParsedRelease {
        raw_title: raw_title.to_owned(),
        title: series_title,
        year,
        season: ep.season,
        seasons: ep.seasons,
        episodes: ep.episodes,
        absolute_episodes: ep.absolute_episodes,
        release_type: ep.release_type,
        quality: qual,
        video_codec: info.video_codec,
        hdr: info.hdr,
        audio_codec: info.audio_codec,
        audio_channels: info.audio_channels,
        release_group,
        languages,
        edition: None,
    }
}
