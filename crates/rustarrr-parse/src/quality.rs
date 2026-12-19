use std::sync::LazyLock;

use regex::Regex;
use rustarrr_domain::{MediaKind, Quality, QualitySource, Resolution};

static RE_2160P: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(2160p|3840x2160)(?:[^a-z0-9]|$)").unwrap());
static RE_1080P: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(1080[pi]|1920x1080)(?:[^a-z0-9]|$)").unwrap()
});
static RE_720P: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(720p|1280x720)(?:[^a-z0-9]|$)").unwrap());
static RE_576P: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(576[pi])(?:[^a-z0-9]|$)").unwrap());
static RE_480P: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(480[pi]|640x480)(?:[^a-z0-9]|$)").unwrap());

static RE_BR_DISK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(br-?disk|bdmv|bdiso|bd25|bd50)(?:[^a-z0-9]|$)").unwrap()
});
static RE_REMUX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])remux(?:[^a-z0-9]|$)").unwrap());
static RE_BLURAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(blu-?ray|bdrip|brrip|bdremux|bd)(?:[^a-z0-9]|$)").unwrap()
});
static RE_WEBRIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])web-?rip(?:[^a-z0-9]|$)").unwrap());
static RE_WEBDL_RIP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])web-?dlrip(?:[^a-z0-9]|$)").unwrap());
static RE_WEBDL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(web-?dl|web-?encode|web)(?:[^a-z0-9]|$)").unwrap()
});
static RE_TV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(hdtv|pdtv|sdtv|dsr|tvrip|hdtvrip)(?:[^a-z0-9]|$)").unwrap()
});
static RE_DVDSCR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])dvd-?scr(?:[^a-z0-9]|$)").unwrap());
static RE_DVD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(dvd-?rip|dvdr|dvd-?[59]|dvd)(?:[^a-z0-9]|$)").unwrap()
});
static RE_WORKPRINT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])workprint(?:[^a-z0-9]|$)").unwrap());
static RE_TELECINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(telecine|hd-?tc)(?:[^a-z0-9]|$)").unwrap());
static RE_TELESYNC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(telesync|hd-?ts)(?:[^a-z0-9]|$)").unwrap());
static RE_CAM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(hd-?cam|cam-?rip|cam)(?:[^a-z0-9]|$)").unwrap()
});

static RE_REPACK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(repack\d*|rerip)(?:[^a-z0-9]|$)").unwrap());
static RE_PROPER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])proper(?:[^a-z0-9]|$)").unwrap());
static RE_REAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])real(?:[^a-z0-9]|$)").unwrap());

pub fn parse_quality(meta: &str, kind: MediaKind, anime_version: u8) -> Quality {
    let explicit_res = detect_resolution(meta);
    let is_movie = matches!(kind, MediaKind::Movie);

    let (source, resolution) = if is_movie && RE_BR_DISK.is_match(meta) {
        (QualitySource::BrDisk, Resolution::Fhd1080)
    } else if is_movie && RE_CAM.is_match(meta) {
        (QualitySource::Cam, Resolution::Unknown)
    } else if is_movie && RE_WORKPRINT.is_match(meta) {
        (QualitySource::Workprint, Resolution::Unknown)
    } else if is_movie && RE_TELECINE.is_match(meta) {
        (QualitySource::Telecine, Resolution::Unknown)
    } else if is_movie && RE_TELESYNC.is_match(meta) {
        (QualitySource::Telesync, explicit_res)
    } else if RE_REMUX.is_match(meta)
        && (RE_BLURAY.is_match(meta) || explicit_res != Resolution::Unknown)
    {
        let res = if explicit_res == Resolution::Unknown {
            Resolution::Fhd1080
        } else {
            explicit_res
        };
        (QualitySource::BlurayRaw, res)
    } else if RE_BLURAY.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown && !is_movie {
            Resolution::Hd720
        } else {
            explicit_res
        };
        (QualitySource::Bluray, res)
    } else if RE_WEBRIP.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown {
            Resolution::Sd480
        } else {
            explicit_res
        };
        (QualitySource::WebRip, res)
    } else if RE_WEBDL.is_match(meta) && !RE_WEBDL_RIP.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown {
            Resolution::Sd480
        } else {
            explicit_res
        };
        (QualitySource::WebDl, res)
    } else if RE_TV.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown {
            Resolution::Sd480
        } else {
            explicit_res
        };
        (QualitySource::Tv, res)
    } else if RE_DVDSCR.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown {
            Resolution::Sd480
        } else {
            explicit_res
        };
        (QualitySource::Dvd, res)
    } else if RE_DVD.is_match(meta) {
        let res = if explicit_res == Resolution::Unknown && !is_movie {
            Resolution::Sd480
        } else {
            explicit_res
        };
        (QualitySource::Dvd, res)
    } else if explicit_res != Resolution::Unknown {
        (QualitySource::Tv, explicit_res)
    } else {
        (QualitySource::Unknown, Resolution::Unknown)
    };

    let repack = RE_REPACK.is_match(meta);
    let proper = !repack && (RE_PROPER.is_match(meta) || anime_version > 1);
    let real = u8::try_from(RE_REAL.find_iter(meta).count()).unwrap_or(u8::MAX);

    Quality {
        source,
        resolution,
        proper,
        repack,
        real,
    }
}

fn detect_resolution(meta: &str) -> Resolution {
    if RE_2160P.is_match(meta) {
        Resolution::Uhd2160
    } else if RE_1080P.is_match(meta) {
        Resolution::Fhd1080
    } else if RE_720P.is_match(meta) {
        Resolution::Hd720
    } else if RE_576P.is_match(meta) {
        Resolution::Sd576
    } else if RE_480P.is_match(meta) {
        Resolution::Sd480
    } else {
        Resolution::Unknown
    }
}
