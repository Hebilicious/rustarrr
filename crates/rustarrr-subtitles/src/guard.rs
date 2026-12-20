use std::collections::HashSet;

use encoding_rs::{SHIFT_JIS, UTF_16BE, UTF_16LE, WINDOWS_874, WINDOWS_1252};
use serde::{Deserialize, Serialize};

use crate::error::{SubtitleError, SubtitleResult};
use crate::srt::{Cue, extract_plain_dialogue, normalize_dialogue_tokens, parse_subtitles};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguageFamily {
    English,
    Thai,
    Japanese,
    Korean,
    Chinese,
    Cyrillic,
    Arabic,
    Latin,
}

pub fn normalize_language_code(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let base = lower.split(['-', '_']).next().unwrap_or(lower.as_str());
    match base {
        "en" | "eng" | "english" => "en".to_owned(),
        "th" | "tha" | "thai" => "th".to_owned(),
        "ja" | "jpn" | "jp" | "japanese" => "ja".to_owned(),
        "ko" | "kor" | "korean" => "ko".to_owned(),
        "zh" | "zho" | "chi" | "chinese" => "zh".to_owned(),
        "ru" | "rus" | "russian" => "ru".to_owned(),
        "uk" | "ukr" | "ukrainian" => "uk".to_owned(),
        "ar" | "ara" | "arabic" => "ar".to_owned(),
        "fr" | "fre" | "fra" | "french" => "fr".to_owned(),
        "es" | "spa" | "spanish" => "es".to_owned(),
        "de" | "ger" | "deu" | "german" => "de".to_owned(),
        "it" | "ita" | "italian" => "it".to_owned(),
        "pt" | "por" | "portuguese" => "pt".to_owned(),
        other => other.to_owned(),
    }
}

pub fn language_family(lang: &str) -> Option<LanguageFamily> {
    match normalize_language_code(lang).as_str() {
        "en" => Some(LanguageFamily::English),
        "th" => Some(LanguageFamily::Thai),
        "ja" => Some(LanguageFamily::Japanese),
        "ko" => Some(LanguageFamily::Korean),
        "zh" => Some(LanguageFamily::Chinese),
        "ru" | "uk" | "bg" | "sr" => Some(LanguageFamily::Cyrillic),
        "ar" | "fa" => Some(LanguageFamily::Arabic),
        "fr" | "es" | "de" | "it" | "pt" | "nl" | "sv" | "pl" => Some(LanguageFamily::Latin),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScriptAnalysis {
    pub total_letters: usize,
    pub target_letters: usize,
    pub target_share: f64,
    pub kana_share: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodedSubtitle {
    pub text: String,
    pub repaired_encoding: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardConfig {
    pub min_letters: usize,
    pub min_thai_share: f64,
    pub min_latin_share: f64,
    pub min_japanese_share: f64,
    pub min_japanese_kana_share: f64,
    pub min_english_reference_overlap: f64,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            min_letters: 12,
            min_thai_share: 0.50,
            min_latin_share: 0.70,
            min_japanese_share: 0.40,
            min_japanese_kana_share: 0.10,
            min_english_reference_overlap: 0.25,
        }
    }
}

fn is_thai(ch: char) -> bool {
    ('\u{0E00}'..='\u{0E7F}').contains(&ch)
}

fn is_latin(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&ch)
}

fn is_kana(ch: char) -> bool {
    ('\u{3040}'..='\u{309F}').contains(&ch) || ('\u{30A0}'..='\u{30FF}').contains(&ch)
}

fn is_cjk(ch: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&ch) || ('\u{3400}'..='\u{4DBF}').contains(&ch)
}

fn is_hangul(ch: char) -> bool {
    ('\u{AC00}'..='\u{D7AF}').contains(&ch) || ('\u{1100}'..='\u{11FF}').contains(&ch)
}

fn is_cyrillic(ch: char) -> bool {
    ('\u{0400}'..='\u{04FF}').contains(&ch)
}

fn is_arabic(ch: char) -> bool {
    ('\u{0600}'..='\u{06FF}').contains(&ch)
}

pub fn analyze_script(text: &str, expected_lang: &str) -> ScriptAnalysis {
    let family = language_family(expected_lang);
    let mut total_letters = 0usize;
    let mut target_letters = 0usize;
    let mut kana_letters = 0usize;

    for ch in text.chars() {
        if !ch.is_alphabetic() {
            continue;
        }
        total_letters += 1;
        if is_kana(ch) {
            kana_letters += 1;
        }
        let matches = match family {
            Some(LanguageFamily::Thai) => is_thai(ch),
            Some(LanguageFamily::English | LanguageFamily::Latin) => is_latin(ch),
            Some(LanguageFamily::Japanese) => is_kana(ch) || is_cjk(ch),
            Some(LanguageFamily::Korean) => is_hangul(ch),
            Some(LanguageFamily::Chinese) => is_cjk(ch),
            Some(LanguageFamily::Cyrillic) => is_cyrillic(ch),
            Some(LanguageFamily::Arabic) => is_arabic(ch),
            None => false,
        };
        if matches {
            target_letters += 1;
        }
    }

    let denom = total_letters.max(1) as f64;
    ScriptAnalysis {
        total_letters,
        target_letters,
        target_share: (target_letters as f64) / denom,
        kana_share: (kana_letters as f64) / denom,
    }
}

pub fn repair_windows874_mojibake(text: &str) -> Option<String> {
    let before = analyze_script(text, "th");
    if before.target_share >= 0.50 {
        return None;
    }

    let (encoded, _, had_unmappable) = WINDOWS_1252.encode(text);
    if had_unmappable {
        return None;
    }
    let (decoded, _, had_errors) = WINDOWS_874.decode(&encoded);
    if had_errors {
        return None;
    }
    let candidate = decoded.into_owned();
    let after = analyze_script(&candidate, "th");
    if after.total_letters > 0
        && after.target_share >= 0.50
        && after.target_share > before.target_share + 0.30
    {
        Some(candidate)
    } else {
        None
    }
}

pub fn decode_and_repair_subtitle(
    raw: &[u8],
    expected_lang: &str,
) -> SubtitleResult<DecodedSubtitle> {
    if raw.is_empty() {
        return Err(SubtitleError::Parse("empty subtitle payload".to_owned()));
    }

    if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = UTF_16LE.decode(rest);
        return maybe_repair_decoded(cow.into_owned(), expected_lang, Some("utf-16le"));
    }
    if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = UTF_16BE.decode(rest);
        return maybe_repair_decoded(cow.into_owned(), expected_lang, Some("utf-16be"));
    }

    let utf8_slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    if let Ok(utf8_str) = std::str::from_utf8(utf8_slice) {
        return maybe_repair_decoded(utf8_str.to_owned(), expected_lang, None);
    }

    let family = language_family(expected_lang);
    let (encoding, label) = match family {
        Some(LanguageFamily::Thai) => (WINDOWS_874, "windows-874"),
        Some(LanguageFamily::Japanese) => (SHIFT_JIS, "shift-jis"),
        _ => (WINDOWS_1252, "windows-1252"),
    };
    let (decoded, _, _) = encoding.decode(raw);
    maybe_repair_decoded(decoded.into_owned(), expected_lang, Some(label))
}

fn maybe_repair_decoded(
    text: String,
    expected_lang: &str,
    initial_repair: Option<&str>,
) -> SubtitleResult<DecodedSubtitle> {
    if matches!(language_family(expected_lang), Some(LanguageFamily::Thai))
        && let Some(repaired) = repair_windows874_mojibake(&text)
    {
        return Ok(DecodedSubtitle {
            text: repaired,
            repaired_encoding: Some("windows-874-mojibake".to_owned()),
        });
    }
    Ok(DecodedSubtitle {
        text,
        repaired_encoding: initial_repair.map(str::to_owned),
    })
}

pub fn verify_script_share(
    cues: &[Cue],
    expected_lang: &str,
    config: &GuardConfig,
) -> SubtitleResult<ScriptAnalysis> {
    let dialogue = extract_plain_dialogue(cues);
    let analysis = analyze_script(&dialogue, expected_lang);

    if analysis.total_letters < config.min_letters {
        return Err(SubtitleError::GuardRejected(format!(
            "insufficient dialogue text ({} letters < {})",
            analysis.total_letters, config.min_letters
        )));
    }

    match language_family(expected_lang) {
        Some(LanguageFamily::Thai) if analysis.target_share < config.min_thai_share => {
            return Err(SubtitleError::GuardRejected(format!(
                "thai script share {:.2} below threshold {:.2}",
                analysis.target_share, config.min_thai_share
            )));
        }
        Some(LanguageFamily::English | LanguageFamily::Latin)
            if analysis.target_share < config.min_latin_share =>
        {
            return Err(SubtitleError::GuardRejected(format!(
                "latin script share {:.2} below threshold {:.2}",
                analysis.target_share, config.min_latin_share
            )));
        }
        Some(LanguageFamily::Japanese)
            if analysis.target_share < config.min_japanese_share
                || analysis.kana_share < config.min_japanese_kana_share =>
        {
            return Err(SubtitleError::GuardRejected(format!(
                "japanese script share {:.2} (kana {:.2}) below thresholds ({:.2}/{:.2})",
                analysis.target_share,
                analysis.kana_share,
                config.min_japanese_share,
                config.min_japanese_kana_share
            )));
        }
        Some(
            LanguageFamily::Korean
            | LanguageFamily::Chinese
            | LanguageFamily::Cyrillic
            | LanguageFamily::Arabic,
        ) if analysis.target_share < config.min_thai_share => {
            return Err(SubtitleError::GuardRejected(format!(
                "script share {:.2} for `{expected_lang}` below threshold {:.2}",
                analysis.target_share, config.min_thai_share
            )));
        }
        None => {
            return Err(SubtitleError::GuardRejected(format!(
                "unsupported subtitle language `{expected_lang}`"
            )));
        }
        _ => {}
    }

    Ok(analysis)
}

pub fn verify_english_against_reference(
    candidate: &[Cue],
    embedded_reference: &[Cue],
    config: &GuardConfig,
) -> SubtitleResult<f64> {
    let cand_tokens: HashSet<String> = normalize_dialogue_tokens(candidate).into_iter().collect();
    let ref_tokens: HashSet<String> = normalize_dialogue_tokens(embedded_reference)
        .into_iter()
        .collect();

    if cand_tokens.is_empty() || ref_tokens.is_empty() {
        return Err(SubtitleError::GuardRejected(
            "cannot validate against empty dialogue token set".to_owned(),
        ));
    }

    let intersection = cand_tokens.intersection(&ref_tokens).count();
    let denom = cand_tokens.len().min(ref_tokens.len()).max(1);
    let overlap = (intersection as f64) / (denom as f64);

    if overlap < config.min_english_reference_overlap {
        return Err(SubtitleError::GuardRejected(format!(
            "english reference overlap {:.2} below threshold {:.2}",
            overlap, config.min_english_reference_overlap
        )));
    }
    Ok(overlap)
}

pub fn decode_parse_and_guard(
    raw: &[u8],
    expected_lang: &str,
    config: &GuardConfig,
) -> SubtitleResult<(Vec<Cue>, DecodedSubtitle, ScriptAnalysis)> {
    let decoded = decode_and_repair_subtitle(raw, expected_lang)?;
    let cues = parse_subtitles(&decoded.text)?;
    let analysis = verify_script_share(&cues, expected_lang, config)?;
    Ok((cues, decoded, analysis))
}
