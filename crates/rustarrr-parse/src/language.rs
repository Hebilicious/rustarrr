use std::collections::BTreeSet;

const CJK_CHINESE_MARKERS: &[&str] = &["简繁", "中文", "国语", "粵語", "台語", "闽南语"];

struct Token {
    start: usize,
    end: usize,
    lower: String,
}

pub fn parse_languages(meta: &str) -> Vec<String> {
    let tokens = tokenize(meta);
    let mut suppressed = vec![false; tokens.len()];

    for i in 0..tokens.len() {
        let tok = tokens[i].lower.as_str();
        if !is_subtitle_marker(tok) {
            continue;
        }
        suppressed[i] = true;

        let prev_sep = i
            .checked_sub(1)
            .map(|p| &meta[tokens[p].end..tokens[i].start]);
        let next_sep = (i + 1 < tokens.len()).then(|| &meta[tokens[i].end..tokens[i + 1].start]);

        let preceded_by_qualifier = i > 0
            && prev_sep.is_some_and(is_inline_sep)
            && is_subtitle_qualifier(&tokens[i - 1].lower);

        let prev_prev_sep = i
            .checked_sub(2)
            .map(|p| &meta[tokens[p].end..tokens[i - 1].start]);
        let tightly_bound_suffix = i > 0
            && is_subtitle_list_language(&tokens[i - 1].lower)
            && is_tighter_suffix_binding(prev_prev_sep, prev_sep, next_sep);

        let next_is_prefix_lang = can_be_prefix_marker(tok)
            && !preceded_by_qualifier
            && !tightly_bound_suffix
            && next_sep.is_some_and(is_prefix_intro_sep)
            && is_consumable_prefix_lang(meta, &tokens, i + 1);

        if next_is_prefix_lang {
            let hyphen_only = next_sep == Some("-");
            let mut j = i + 1;
            while j < tokens.len() {
                let sep = &meta[tokens[j - 1].end..tokens[j].start];
                let sep_ok = if j == i + 1 {
                    is_prefix_intro_sep(sep)
                } else if hyphen_only {
                    is_tight_list_sep(sep)
                } else {
                    is_inline_sep(sep)
                };
                if !sep_ok || !is_consumable_prefix_lang(meta, &tokens, j) {
                    break;
                }
                suppressed[j] = true;
                j += 1;
            }
            continue;
        }

        if i > 0 && prev_sep.is_some_and(is_inline_sep) {
            let mut prev = i - 1;
            if is_style_sub_qualifier(&tokens[prev].lower) {
                suppressed[prev] = true;
                if prev > 0
                    && is_inline_sep(&meta[tokens[prev - 1].end..tokens[prev].start])
                    && is_subtitle_list_language(&tokens[prev - 1].lower)
                {
                    prev -= 1;
                } else {
                    continue;
                }
            }
            if is_subtitle_list_language(&tokens[prev].lower) {
                suppressed[prev] = true;
                while prev > 0 {
                    let join_sep = &meta[tokens[prev - 1].end..tokens[prev].start];
                    if is_explicit_list_joiner(join_sep)
                        && is_subtitle_list_language(&tokens[prev - 1].lower)
                    {
                        prev -= 1;
                        suppressed[prev] = true;
                    } else {
                        break;
                    }
                }
            }
        }
    }

    let mut out = BTreeSet::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if !suppressed[idx]
            && let Some(lang) = audio_language(&tok.lower)
        {
            out.insert(lang);
        }
    }
    if has_audio_cjk_chinese(meta, &tokens) {
        out.insert("Chinese");
    }

    out.into_iter().map(str::to_owned).collect()
}

fn has_audio_cjk_chinese(meta: &str, tokens: &[Token]) -> bool {
    for marker in CJK_CHINESE_MARKERS {
        for (start, matched) in meta.match_indices(marker) {
            let end = start + matched.len();
            let followed_by_sub = tokens.iter().find(|t| t.start >= end).is_some_and(|t| {
                is_inline_sep(&meta[end..t.start]) && is_subtitle_marker(&t.lower)
            });
            let preceded_by_prefix_sub = tokens.iter().rfind(|t| t.end <= start).is_some_and(|t| {
                is_prefix_intro_sep(&meta[t.end..start])
                    && is_subtitle_marker(&t.lower)
                    && can_be_prefix_marker(&t.lower)
            });
            if !followed_by_sub && !preceded_by_prefix_sub {
                return true;
            }
        }
    }
    false
}

fn is_tighter_suffix_binding(
    prev_prev_sep: Option<&str>,
    prev_sep: Option<&str>,
    next_sep: Option<&str>,
) -> bool {
    match (prev_sep, next_sep) {
        (Some("-"), next) if next != Some("-") => true,
        (Some("_"), next) if next != Some("_") => true,
        (Some(" "), Some(".")) => prev_prev_sep != Some(" "),
        _ => false,
    }
}

fn tokenize(meta: &str) -> Vec<Token> {
    let bytes = meta.as_bytes();
    let mut tokens = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_alphanumeric() {
            let start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_alphanumeric() {
                idx += 1;
            }
            tokens.push(Token {
                start,
                end: idx,
                lower: meta[start..idx].to_ascii_lowercase(),
            });
        } else {
            idx += 1;
        }
    }
    tokens
}

fn is_consumable_prefix_lang(meta: &str, tokens: &[Token], idx: usize) -> bool {
    if !is_subtitle_list_language(&tokens[idx].lower) {
        return false;
    }
    if idx + 1 < tokens.len()
        && is_inline_sep(&meta[tokens[idx].end..tokens[idx + 1].start])
        && (is_subtitle_marker(&tokens[idx + 1].lower) || is_audio_marker(&tokens[idx + 1].lower))
    {
        return false;
    }
    true
}

fn is_inline_sep(sep: &str) -> bool {
    !sep.is_empty()
        && !sep.contains(" - ")
        && !sep.contains(".-.")
        && sep
            .chars()
            .all(|c| matches!(c, ' ' | '.' | '_' | '-' | '/' | '+' | '&'))
}

fn is_prefix_intro_sep(sep: &str) -> bool {
    is_inline_sep(sep)
        || (!sep.is_empty() && sep.contains(':') && sep.chars().all(|c| matches!(c, ' ' | ':')))
}

fn is_tight_list_sep(sep: &str) -> bool {
    matches!(sep, "-" | "/" | "+" | "&")
}

fn is_explicit_list_joiner(sep: &str) -> bool {
    !sep.is_empty()
        && sep.chars().any(|c| matches!(c, '/' | '+' | '&'))
        && sep.chars().all(|c| matches!(c, ' ' | '/' | '+' | '&'))
}

fn is_subtitle_marker(tok: &str) -> bool {
    matches!(
        tok,
        "sub"
            | "subs"
            | "subtitle"
            | "subtitles"
            | "subbed"
            | "softsub"
            | "softsubs"
            | "hardsub"
            | "hardsubs"
    )
}

fn can_be_prefix_marker(tok: &str) -> bool {
    tok != "subbed"
}

fn is_audio_marker(tok: &str) -> bool {
    matches!(tok, "dub" | "dubbed" | "audio")
}

fn is_style_sub_qualifier(tok: &str) -> bool {
    matches!(
        tok,
        "soft" | "hard" | "forced" | "embedded" | "internal" | "external" | "full"
    )
}

fn is_subtitle_qualifier(tok: &str) -> bool {
    is_style_sub_qualifier(tok) || matches!(tok, "multi" | "multiple" | "dual" | "no" | "matching")
}

fn is_subtitle_list_language(tok: &str) -> bool {
    audio_language(tok).is_some()
        || matches!(
            tok,
            "spa"
                | "it"
                | "fr"
                | "de"
                | "es"
                | "pt"
                | "ru"
                | "ko"
                | "zh"
                | "nl"
                | "sv"
                | "no"
                | "da"
                | "fi"
                | "pl"
                | "tr"
                | "ar"
                | "hi"
                | "th"
                | "lat"
                | "mul"
                | "und"
        )
}

fn audio_language(tok: &str) -> Option<&'static str> {
    match tok {
        "arabic" | "ara" => Some("Arabic"),
        "chinese" | "cht" | "chs" | "mandarin" => Some("Chinese"),
        "danish" | "dan" => Some("Danish"),
        "dutch" | "nld" => Some("Dutch"),
        "english" | "eng" | "en" => Some("English"),
        "finnish" | "fin" => Some("Finnish"),
        "truefrench" | "french" | "vff" | "vfq" | "fre" => Some("French"),
        "german" | "ger" | "deu" => Some("German"),
        "hindi" | "hin" => Some("Hindi"),
        "italian" | "ita" => Some("Italian"),
        "japanese" | "jpn" | "jap" | "ja" => Some("Japanese"),
        "korean" | "kor" => Some("Korean"),
        "norwegian" | "nor" => Some("Norwegian"),
        "polish" | "pol" => Some("Polish"),
        "portuguese" | "por" => Some("Portuguese"),
        "russian" | "rus" => Some("Russian"),
        "spanish" | "esp" => Some("Spanish"),
        "swedish" | "swe" => Some("Swedish"),
        "thai" | "tha" => Some("Thai"),
        "turkish" | "tur" => Some("Turkish"),
        _ => None,
    }
}
