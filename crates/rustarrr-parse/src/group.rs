use std::sync::LazyLock;

use regex::Regex;
use rustarrr_domain::MediaKind;

static RE_LEADING_GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\[([^\[\]]{1,64})\]\s*").unwrap());
static RE_VIDEO_EXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:mkv|mp4|avi|mov|wmv|ts|m4v)$").unwrap());
static RE_TRAILING_SITE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\[(?:TGx|eztv|rartv|ettv|QxR|YTS\.MX|YTS\.LT|YTS\.AM|YIFY|Batch|END|Multi-?Subs?|Eng-?Subs?|Dual-?Audio|weekly|[0-9a-f]{8})\]|\([^)]*(?:Multi-?Subs?|Weekly|VOSTFR|English-Sub)[^)]*\)|_[A-Za-z0-9]+|\[[A-Za-z0-9]+)$").unwrap()
});
static RE_DASH_GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)-([A-Za-z0-9]+(?:[.\-][A-Za-z0-9]+)?)$").unwrap());
static RE_TRAILING_BRACKET_GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[([A-Za-z0-9][A-Za-z0-9.\-_]{1,24})\]$").unwrap());
static RE_PAREN_END_GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\([^)]*\s([A-Za-z][A-Za-z0-9]{2,20})\)$").unwrap());

const NON_GROUP_TOKENS: &[&str] = &[
    "dl",
    "rip",
    "hd",
    "ma",
    "x264",
    "x265",
    "h264",
    "h265",
    "hevc",
    "avc",
    "aac",
    "ac3",
    "eac3",
    "dts",
    "flac",
    "opus",
    "10bit",
    "8bit",
    "hdr",
    "hdr10",
    "dv",
    "dovi",
    "atmos",
    "multi",
    "dual",
    "subs",
    "sub",
    "multi-subs",
    "multi-sub",
    "eng-subs",
    "eng-sub",
    "dual-audio",
    "vostfr",
    "end",
    "batch",
    "weekly",
    "complete",
    "proper",
    "repack",
    "real",
    "1080p",
    "720p",
    "2160p",
    "480p",
    "576p",
    "4k",
    "uhd",
    "5.1",
    "7.1",
    "2.0",
    "1.0",
    "mp4",
    "mkv",
    "avi",
    "encode",
    "audio",
    "dub",
    "eng",
    "ita",
    "fre",
    "ger",
    "spa",
    "jpn",
    "cht",
    "chs",
];

pub fn extract_leading_group(raw: &str) -> (Option<String>, &str) {
    if let Some(caps) = RE_LEADING_GROUP.captures(raw) {
        let m = caps.get(0).unwrap();
        let group = caps[1].trim();
        if !group.is_empty() && !is_non_group_token(group) {
            return (Some(group.to_owned()), &raw[m.end()..]);
        }
    }
    (None, raw)
}

pub fn extract_release_group(
    raw: &str,
    meta: &str,
    kind: MediaKind,
    leading_group: Option<String>,
) -> Option<String> {
    if !matches!(kind, MediaKind::Movie)
        && let Some(g) = leading_group
    {
        return Some(g);
    }

    let stripped = strip_ext_and_trailers(meta.trim());

    if let Some(caps) = RE_DASH_GROUP.captures(&stripped) {
        let mut candidate = caps[1].trim();
        let mut before = stripped[..caps.get(0).unwrap().start()].to_owned();
        while is_compound_dash_suffix(&before, candidate) {
            if let Some((head, tail)) = candidate.split_once('-') {
                before.push('-');
                before.push_str(head);
                candidate = tail.trim();
            } else {
                candidate = "";
                break;
            }
        }
        let all_meta_parts = candidate
            .split(['.', '-'])
            .all(|part| is_non_group_token(part) || is_pure_number(part));
        if !candidate.is_empty()
            && !all_meta_parts
            && !before.trim().is_empty()
            && !is_pure_number(candidate)
            && candidate.len() >= 2
        {
            return Some(candidate.to_owned());
        }
    }

    if let Some(caps) = RE_PAREN_END_GROUP.captures(&stripped) {
        let candidate = caps[1].trim();
        if !is_non_group_token(candidate) && !is_source_or_lang(candidate) {
            return Some(candidate.to_owned());
        }
    }

    let raw_no_ext = RE_VIDEO_EXT.replace(raw.trim(), "");
    if let Some(caps) = RE_TRAILING_BRACKET_GROUP.captures(raw_no_ext.trim()) {
        let candidate = caps[1].trim();
        if !is_crc32(candidate) && !is_non_group_token(candidate) {
            return Some(candidate.to_owned());
        }
    }

    None
}

fn strip_ext_and_trailers(input: &str) -> String {
    let mut s = RE_VIDEO_EXT.replace(input.trim(), "").trim().to_owned();
    loop {
        let next = RE_TRAILING_SITE.replace(s.trim(), "").trim().to_owned();
        if next == s {
            break;
        }
        s = next;
    }
    if let Some(idx) = s.find(" | ") {
        s = s[..idx].trim().to_owned();
    }
    s
}

fn is_compound_dash_suffix(before: &str, candidate: &str) -> bool {
    let first = candidate.split(['.', '-']).next().unwrap_or("");
    let prev = before
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("");
    matches!(
        (
            prev.to_ascii_lowercase().as_str(),
            first.to_ascii_lowercase().as_str()
        ),
        ("web", "dl" | "rip" | "encode")
            | ("blu", "ray")
            | ("dts", "hd")
            | ("e", "ac3")
            | ("multi", "subs" | "sub")
            | ("eng", "subs" | "sub")
            | ("dual", "audio")
            | ("hevc", "10bit")
    )
}

fn is_non_group_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    NON_GROUP_TOKENS.contains(&lower.as_str())
}

fn is_source_or_lang(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "japanese"
            | "english"
            | "french"
            | "german"
            | "italian"
            | "spanish"
            | "korean"
            | "chinese"
            | "russian"
            | "bluray"
            | "webrip"
            | "hdtv"
    )
}

fn is_pure_number(s: &str) -> bool {
    s.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn is_crc32(s: &str) -> bool {
    s.len() == 8 && s.chars().all(|c| c.is_ascii_hexdigit())
}
