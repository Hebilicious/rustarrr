use std::sync::LazyLock;

use regex::Regex;

static RE_EDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|[\s._\-\(\[])((?:(?:collectors?|special|ultimate|extended|directors?|theatrical|final|unrated|uncut|remastered|imax|open[\s._-]matte)[\s._-]+)*(?:directors?[\s._-]cut|theatrical[\s._-]cut|final[\s._-]cut|open[\s._-]matte|collectors?[\s._-]extended(?:[\s._-]edition)?|extended(?:[\s._-]cut|[\s._-]edition)?|unrated|uncut|remastered|imax|special[\s._-]edition|ultimate[\s._-]edition|collectors?[\s._-]edition)(?:[\s._-]+(?:remastered|extended|unrated|imax))*)(?:$|[\s._\-\)\]])").unwrap()
});

pub fn parse_edition(meta: &str) -> Option<String> {
    let caps = RE_EDITION.captures(meta)?;
    let raw = caps[1].replace(['.', '_'], " ");
    let words: Vec<&str> = raw
        .split_whitespace()
        .filter(|w| !w.eq_ignore_ascii_case("edition"))
        .collect();
    if words.is_empty() {
        None
    } else {
        Some(words.join(" "))
    }
}
