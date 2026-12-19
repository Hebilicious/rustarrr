use std::sync::LazyLock;

use regex::Regex;

static RE_H265: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(x265|h[.\s]?265|hevc)(?:[^a-z0-9]|$)").unwrap()
});
static RE_H264: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(x264|h[.\s]?264|avc)(?:[^a-z0-9]|$)").unwrap()
});
static RE_AV1: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])av1(?:[^a-z0-9]|$)").unwrap());
static RE_VP9: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])vp9(?:[^a-z0-9]|$)").unwrap());
static RE_XVID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])xvid(?:[^a-z0-9]|$)").unwrap());
static RE_DIVX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])divx(?:[^a-z0-9]|$)").unwrap());
static RE_MPEG2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])mpeg-?2(?:[^a-z0-9]|$)").unwrap());

static RE_DV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(dolby[\s._-]?vision|dovi|dv)(?:[^a-z0-9]|$)").unwrap()
});
static RE_HDR10_PLUS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])hdr10(?:\+|plus)(?:[^a-z0-9]|$)").unwrap());
static RE_HDR10: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])hdr10(?:[^a-z0-9+]|$)").unwrap());
static RE_HDR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])hdr(?:[^a-z0-9]|$)").unwrap());
static RE_HLG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])hlg(?:[^a-z0-9]|$)").unwrap());

static RE_TRUEHD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])true[\s._-]?hd(?:[^a-z0-9]|$)").unwrap());
static RE_DTS_HD_MA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])dts-?hd[\s._-]?ma(?:[^a-z0-9]|$)").unwrap());
static RE_DTS_HD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])dts-?hd(?:[^a-z0-9]|$)").unwrap());
static RE_DTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])dts(?:[^a-z0-9]|$)").unwrap());
static RE_EAC3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^|[^a-z0-9])(ddp|dd\+|e-?ac-?3)(?:[\s._-]?[1257][.\s]?[01])?(?:[^a-z0-9]|$)",
    )
    .unwrap()
});
static RE_AC3: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(ac-?3|dd)(?:[\s._-]?[1257][.\s]?[01])?(?:[^a-z0-9]|$)")
        .unwrap()
});
static RE_AAC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])aac(?:[\s._-]?[1257][.\s]?[01])?(?:[^a-z0-9]|$)").unwrap()
});
static RE_FLAC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])flac(?:[^a-z0-9]|$)").unwrap());
static RE_OPUS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])opus(?:[^a-z0-9]|$)").unwrap());
static RE_PCM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])l?pcm(?:[^a-z0-9]|$)").unwrap());
static RE_MP3: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])mp3(?:[^a-z0-9]|$)").unwrap());

static RE_CH_71: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9])7[.\s]1(?:[^0-9]|$)").unwrap());
static RE_CH_51: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9])5[.\s]1(?:[^0-9]|$)").unwrap());
static RE_CH_20: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9])2[.\s]0(?:[^0-9]|$)").unwrap());
static RE_CH_10: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^0-9])1[.\s]0(?:[^0-9]|$)").unwrap());
static RE_ATMOS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])atmos(?:[^a-z0-9]|$)").unwrap());

pub struct MediaInfo {
    pub video_codec: Option<String>,
    pub hdr: Vec<String>,
    pub audio_codec: Option<String>,
    pub audio_channels: Option<String>,
}

pub fn parse_media_info(meta: &str) -> MediaInfo {
    MediaInfo {
        video_codec: detect_video_codec(meta).map(str::to_owned),
        hdr: detect_hdr(meta),
        audio_codec: detect_audio_codec(meta).map(str::to_owned),
        audio_channels: detect_audio_channels(meta),
    }
}

fn detect_video_codec(meta: &str) -> Option<&'static str> {
    if RE_H265.is_match(meta) {
        Some("H.265")
    } else if RE_H264.is_match(meta) {
        Some("H.264")
    } else if RE_AV1.is_match(meta) {
        Some("AV1")
    } else if RE_VP9.is_match(meta) {
        Some("VP9")
    } else if RE_XVID.is_match(meta) {
        Some("XviD")
    } else if RE_DIVX.is_match(meta) {
        Some("DivX")
    } else if RE_MPEG2.is_match(meta) {
        Some("MPEG-2")
    } else {
        None
    }
}

fn detect_hdr(meta: &str) -> Vec<String> {
    let mut out = Vec::new();
    if RE_DV.is_match(meta) {
        out.push("Dolby Vision".to_owned());
    }
    if RE_HDR10_PLUS.is_match(meta) {
        out.push("HDR10+".to_owned());
    } else if RE_HDR10.is_match(meta) {
        out.push("HDR10".to_owned());
    } else if RE_HDR.is_match(meta) {
        out.push("HDR".to_owned());
    }
    if RE_HLG.is_match(meta) {
        out.push("HLG".to_owned());
    }
    out
}

fn detect_audio_codec(meta: &str) -> Option<&'static str> {
    if RE_TRUEHD.is_match(meta) {
        Some("TrueHD")
    } else if RE_DTS_HD_MA.is_match(meta) {
        Some("DTS-HD MA")
    } else if RE_DTS_HD.is_match(meta) {
        Some("DTS-HD")
    } else if RE_DTS.is_match(meta) {
        Some("DTS")
    } else if RE_EAC3.is_match(meta) {
        Some("EAC3")
    } else if RE_AC3.is_match(meta) {
        Some("AC3")
    } else if RE_FLAC.is_match(meta) {
        Some("FLAC")
    } else if RE_OPUS.is_match(meta) {
        Some("Opus")
    } else if RE_PCM.is_match(meta) {
        Some("PCM")
    } else if RE_AAC.is_match(meta) {
        Some("AAC")
    } else if RE_MP3.is_match(meta) {
        Some("MP3")
    } else {
        None
    }
}

fn detect_audio_channels(meta: &str) -> Option<String> {
    let base = if RE_CH_71.is_match(meta) {
        Some("7.1")
    } else if RE_CH_51.is_match(meta) {
        Some("5.1")
    } else if RE_CH_20.is_match(meta) {
        Some("2.0")
    } else if RE_CH_10.is_match(meta) {
        Some("1.0")
    } else {
        None
    };

    let atmos = RE_ATMOS.is_match(meta);
    match (base, atmos) {
        (Some(ch), true) => Some(format!("{ch} Atmos")),
        (Some(ch), false) => Some(ch.to_owned()),
        (None, true) => Some("Atmos".to_owned()),
        (None, false) => None,
    }
}
