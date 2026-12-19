use std::sync::LazyLock;

use regex::Regex;

static RE_PAREN_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(((?:19|20)\d{2})\)").unwrap());
static RE_BARE_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:19|20)\d{2}").unwrap());
static RE_ORDINAL_SEASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+\d+(?:st|nd|rd|th)\s+Season$").unwrap()
});
static RE_TRAILING_YEAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s._\-])\(?((?:19|20)\d{2})\)?$").unwrap());
static RE_MOVIE_STOP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])(2160p|1080[pi]|720p|576p|480p|bluray|blu-ray|bdrip|brrip|web-?dl|web-?rip|hdtv|dvdrip|dvdscr|cam|hdcam|telesync|telecine|workprint)(?:$|[\s._\-\)\]])").unwrap()
});

pub struct MovieTitleYear {
    pub title: String,
    pub year: Option<u16>,
    pub meta_start: usize,
}

pub fn parse_movie_title_year(raw: &str) -> MovieTitleYear {
    if let Some(caps) = RE_PAREN_YEAR.captures_iter(raw).last() {
        let m = caps.get(0).unwrap();
        let year: u16 = caps[1].parse().unwrap_or(0);
        let title_raw = &raw[..m.start()];
        if !title_raw.trim().is_empty() && (1900..=2099).contains(&year) {
            return MovieTitleYear {
                title: clean_movie_title(title_raw),
                year: Some(year),
                meta_start: m.end(),
            };
        }
    }

    let mut chosen: Option<(usize, usize, u16)> = None;
    for m in RE_BARE_YEAR.find_iter(raw) {
        let prev_ok = raw[..m.start()]
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, ' ' | '.' | '_' | '-' | '(' | '['));
        let next_ok = raw[m.end()..]
            .chars()
            .next()
            .is_none_or(|c| matches!(c, ' ' | '.' | '_' | '-' | ')' | ']'));
        if !prev_ok || !next_ok {
            continue;
        }
        let year: u16 = m.as_str().parse().unwrap_or(0);
        if (1900..=2099).contains(&year) {
            let prefix =
                raw[..m.start()].trim_matches(|c: char| matches!(c, ' ' | '.' | '_' | '-'));
            if !prefix.is_empty() {
                chosen = Some((m.start(), m.end(), year));
            }
        }
    }

    if let Some((start, end, year)) = chosen {
        return MovieTitleYear {
            title: clean_movie_title(&raw[..start]),
            year: Some(year),
            meta_start: end,
        };
    }

    let cut = RE_MOVIE_STOP.find(raw).map_or(raw.len(), |m| m.start());
    MovieTitleYear {
        title: clean_movie_title(&raw[..cut]),
        year: None,
        meta_start: cut,
    }
}

pub fn clean_series_title_and_year(raw_title: &str) -> (String, Option<u16>) {
    let mut s = raw_title.trim().to_owned();

    if s.contains(" / ") {
        let parts: Vec<&str> = s.split(" / ").map(str::trim).filter(|p| !p.is_empty()).collect();
        if let Some(latin) = parts.iter().find(|p| p.chars().any(|c| c.is_ascii_alphabetic())) {
            s = (*latin).to_owned();
        }
    }

    s = s.replace('_', " ");
    if !s.contains(' ') && s.contains('.') {
        s = s.replace('.', " ");
    }

    let s = s.trim_end_matches(|c: char| matches!(c, ' ' | '.' | '-'));
    let s = collapse_spaces(s);

    let stripped_ordinal = RE_ORDINAL_SEASON.replace(&s, "").trim().to_owned();
    let check_for_year = if RE_TRAILING_YEAR.is_match(&stripped_ordinal) {
        stripped_ordinal
    } else {
        s
    };

    if let Some(caps) = RE_TRAILING_YEAR.captures(&check_for_year) {
        let m = caps.get(0).unwrap();
        let year: u16 = caps[1].parse().unwrap_or(0);
        let prefix = check_for_year[..m.start()].trim();
        if !prefix.is_empty() && (1900..=2099).contains(&year) {
            return (prefix.to_owned(), Some(year));
        }
    }

    (check_for_year, None)
}

fn clean_movie_title(raw: &str) -> String {
    let s = raw.trim().trim_end_matches(|c: char| matches!(c, '.' | '_' | '-'));
    let s = s.replace('*', "");
    let s = s.replace('_', " ");

    let replaced = if s.contains(' ') {
        s.replace('.', " ")
    } else {
        replace_dots_preserving_abbrev(&s)
    };

    let trimmed = replaced.trim();
    if trimmed.contains("  ") && raw.contains(". ") {
        trimmed.to_owned()
    } else {
        collapse_spaces(trimmed)
    }
}

fn replace_dots_preserving_abbrev(s: &str) -> String {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() <= 1 {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            let prev = parts[idx - 1];
            let keep_dot = prev.eq_ignore_ascii_case("dr")
                || (idx == 1 && prev.len() == 1 && prev.chars().all(|c| c.is_ascii_alphabetic()));
            if keep_dot {
                out.push_str(". ");
            } else {
                out.push(' ');
            }
        }
        out.push_str(part);
    }
    out
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.trim().chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}
