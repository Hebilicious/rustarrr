use std::sync::LazyLock;

use regex::Regex;

static RE_ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(english|eng|en)(?:[\s._-]?subs?)?(?:[^a-z0-9]|$)").unwrap()
});
static RE_FRENCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(truefrench|french|vff|vfq|fre)(?:[^a-z0-9]|$)").unwrap()
});
static RE_GERMAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(german|ger|deu)(?:[^a-z0-9]|$)").unwrap());
static RE_SPANISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(spanish|esp)(?:[^a-z0-9]|$)").unwrap());
static RE_ITALIAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(italian|ita)(?:[^a-z0-9]|$)").unwrap());
static RE_JAPANESE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(japanese)(?:[\s._-]?subs?)?(?:[^a-z0-9]|$)").unwrap()
});
static RE_KOREAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(korean|kor)(?:[^a-z0-9]|$)").unwrap());
static RE_CHINESE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[^a-z0-9])(chinese|cht|chs|mandarin)(?:[^a-z0-9]|$)|简繁|中文|国语|粵語|台語|闽南语")
        .unwrap()
});
static RE_DANISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(danish|dan)(?:[^a-z0-9]|$)").unwrap());
static RE_NORWEGIAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(norwegian|nor)(?:[^a-z0-9]|$)").unwrap());
static RE_RUSSIAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(russian|rus)(?:[^a-z0-9]|$)").unwrap());
static RE_HINDI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(hindi|hin)(?:[^a-z0-9]|$)").unwrap());
static RE_THAI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(thai|tha)(?:[^a-z0-9]|$)").unwrap());
static RE_PORTUGUESE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(portuguese|por)(?:[^a-z0-9]|$)").unwrap());
static RE_POLISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(polish|pol)(?:[^a-z0-9]|$)").unwrap());
static RE_DUTCH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(dutch|nld)(?:[^a-z0-9]|$)").unwrap());
static RE_SWEDISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(swedish|swe)(?:[^a-z0-9]|$)").unwrap());
static RE_FINNISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(finnish|fin)(?:[^a-z0-9]|$)").unwrap());
static RE_TURKISH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(turkish|tur)(?:[^a-z0-9]|$)").unwrap());
static RE_ARABIC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(arabic|ara)(?:[^a-z0-9]|$)").unwrap());

pub fn parse_languages(meta: &str) -> Vec<String> {
    let rules: &[(&str, &Regex)] = &[
        ("Arabic", &RE_ARABIC),
        ("Chinese", &RE_CHINESE),
        ("Danish", &RE_DANISH),
        ("Dutch", &RE_DUTCH),
        ("English", &RE_ENGLISH),
        ("Finnish", &RE_FINNISH),
        ("French", &RE_FRENCH),
        ("German", &RE_GERMAN),
        ("Hindi", &RE_HINDI),
        ("Italian", &RE_ITALIAN),
        ("Japanese", &RE_JAPANESE),
        ("Korean", &RE_KOREAN),
        ("Norwegian", &RE_NORWEGIAN),
        ("Polish", &RE_POLISH),
        ("Portuguese", &RE_PORTUGUESE),
        ("Russian", &RE_RUSSIAN),
        ("Spanish", &RE_SPANISH),
        ("Swedish", &RE_SWEDISH),
        ("Thai", &RE_THAI),
        ("Turkish", &RE_TURKISH),
    ];

    let mut out = Vec::new();
    for &(name, re) in rules {
        if re.is_match(meta) {
            out.push(name.to_owned());
        }
    }
    out
}
