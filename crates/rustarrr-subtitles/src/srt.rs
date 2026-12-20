use serde::{Deserialize, Serialize};

use crate::error::{SubtitleError, SubtitleResult};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cue {
    pub index: u32,
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

pub fn parse_subtitles(input: &str) -> SubtitleResult<Vec<Cue>> {
    let trimmed = input.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(SubtitleError::Parse("empty subtitle content".to_owned()));
    }
    if trimmed.starts_with("[Script Info]") || trimmed.contains("\n[Events]") {
        parse_ass(trimmed)
    } else if trimmed.starts_with("WEBVTT") {
        parse_vtt(trimmed)
    } else {
        parse_srt(trimmed)
    }
}

pub fn parse_srt(input: &str) -> SubtitleResult<Vec<Cue>> {
    let normalized = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut cues = Vec::new();

    for block in normalized.split("\n\n") {
        let lines: Vec<&str> = block
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let timing_idx = lines.iter().position(|line| line.contains("-->"));
        let Some(timing_idx) = timing_idx else {
            continue;
        };
        let Some((start_ms, end_ms)) = parse_timing_line(lines[timing_idx]) else {
            continue;
        };
        if end_ms <= start_ms {
            continue;
        }
        let text = lines[timing_idx + 1..].join("\n").trim().to_owned();
        if text.is_empty() {
            continue;
        }
        let index = (cues.len() + 1) as u32;
        cues.push(Cue {
            index,
            start_ms,
            end_ms,
            text,
        });
    }

    if cues.is_empty() {
        return Err(SubtitleError::Parse("no valid SRT cues found".to_owned()));
    }
    Ok(cues)
}

pub fn parse_vtt(input: &str) -> SubtitleResult<Vec<Cue>> {
    let normalized = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let body = normalized
        .strip_prefix("WEBVTT")
        .unwrap_or(&normalized)
        .trim_start_matches(|c| c != '\n');
    parse_srt(body)
}

pub fn parse_ass(input: &str) -> SubtitleResult<Vec<Cue>> {
    let normalized = input
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let mut in_events = false;
    let mut start_col = 1usize;
    let mut end_col = 2usize;
    let mut text_col = 9usize;
    let mut cues = Vec::new();

    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("[Events]") {
            in_events = true;
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_events = false;
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(fmt_rest) = trimmed.strip_prefix("Format:") {
            for (idx, col) in fmt_rest.split(',').enumerate() {
                match col.trim().to_ascii_lowercase().as_str() {
                    "start" => start_col = idx,
                    "end" => end_col = idx,
                    "text" => text_col = idx,
                    _ => {}
                }
            }
            continue;
        }
        if let Some(dialogue) = trimmed.strip_prefix("Dialogue:") {
            let parts: Vec<&str> = dialogue.splitn(text_col + 1, ',').collect();
            if parts.len() <= text_col {
                continue;
            }
            let Some(start_ms) = parse_ass_timestamp(parts[start_col].trim()) else {
                continue;
            };
            let Some(end_ms) = parse_ass_timestamp(parts[end_col].trim()) else {
                continue;
            };
            if end_ms <= start_ms {
                continue;
            }
            let text = clean_ass_text(parts[text_col]);
            if text.is_empty() {
                continue;
            }
            cues.push(Cue {
                index: (cues.len() + 1) as u32,
                start_ms,
                end_ms,
                text,
            });
        }
    }

    if cues.is_empty() {
        return Err(SubtitleError::Parse(
            "no valid ASS/SSA dialogue cues found".to_owned(),
        ));
    }
    cues.sort_by_key(|c| (c.start_ms, c.end_ms));
    for (idx, cue) in cues.iter_mut().enumerate() {
        cue.index = (idx + 1) as u32;
    }
    Ok(cues)
}

pub fn clean_ass_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_brace = false;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            in_brace = true;
            continue;
        }
        if ch == '}' {
            in_brace = false;
            continue;
        }
        if in_brace {
            continue;
        }
        if ch == '\\' {
            match chars.peek().copied() {
                Some('N' | 'n') => {
                    chars.next();
                    out.push('\n');
                    continue;
                }
                Some('h') => {
                    chars.next();
                    out.push(' ');
                    continue;
                }
                _ => {}
            }
        }
        out.push(ch);
    }
    out.trim().to_owned()
}

pub fn format_srt(cues: &[Cue]) -> String {
    let mut out = String::new();
    for (idx, cue) in cues.iter().enumerate() {
        let start = cue.start_ms.max(0);
        let end = cue.end_ms.max(start + 1);
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            idx + 1,
            format_srt_timestamp(start),
            format_srt_timestamp(end),
            cue.text.trim()
        ));
    }
    out
}

pub fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for ch in text.chars() {
        match ch {
            '<' => in_angle = true,
            '>' => in_angle = false,
            '{' => in_brace = true,
            '}' => in_brace = false,
            _ if !in_angle && !in_brace => out.push(ch),
            _ => {}
        }
    }
    out
}

pub fn normalize_dialogue_tokens(cues: &[Cue]) -> Vec<String> {
    let mut tokens = Vec::new();
    for cue in cues {
        let cleaned = strip_markup(&cue.text).to_lowercase();
        let mut current = String::new();
        for ch in cleaned.chars() {
            if ch.is_alphanumeric() {
                current.push(ch);
            } else if !current.is_empty() {
                if current.chars().count() >= 3 {
                    tokens.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
        }
        if current.chars().count() >= 3 {
            tokens.push(current);
        }
    }
    tokens
}

pub fn extract_plain_dialogue(cues: &[Cue]) -> String {
    cues.iter()
        .map(|cue| strip_markup(&cue.text))
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_timing_line(line: &str) -> Option<(i64, i64)> {
    let (lhs, rhs) = line.split_once("-->")?;
    let start = parse_srt_timestamp(lhs.trim())?;
    let rhs_token = rhs.split_whitespace().next()?;
    let end = parse_srt_timestamp(rhs_token.trim())?;
    Some((start, end))
}

fn parse_srt_timestamp(raw: &str) -> Option<i64> {
    let cleaned = raw.trim().replace(',', ".");
    let (hms, frac) = cleaned.split_once('.')?;
    let mut parts = hms.split(':');
    let (h, m, s) = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(h), Some(m), Some(s), None) => (
            h.parse::<i64>().ok()?,
            m.parse::<i64>().ok()?,
            s.parse::<i64>().ok()?,
        ),
        (Some(m), Some(s), None, None) => (0, m.parse::<i64>().ok()?, s.parse::<i64>().ok()?),
        _ => return None,
    };
    if !(0..60).contains(&m) || !(0..60).contains(&s) || h < 0 {
        return None;
    }
    let ms_digits: String = frac.chars().take(3).collect();
    if ms_digits.is_empty() || !ms_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let scale = match ms_digits.len() {
        1 => 100,
        2 => 10,
        _ => 1,
    };
    let ms = ms_digits.parse::<i64>().ok()? * scale;
    Some(((h * 3600 + m * 60 + s) * 1000) + ms)
}

fn parse_ass_timestamp(raw: &str) -> Option<i64> {
    let (hms, cs_str) = raw.split_once('.')?;
    let mut parts = hms.split(':');
    let h = parts.next()?.parse::<i64>().ok()?;
    let m = parts.next()?.parse::<i64>().ok()?;
    let s = parts.next()?.parse::<i64>().ok()?;
    if parts.next().is_some() || !(0..60).contains(&m) || !(0..60).contains(&s) || h < 0 {
        return None;
    }
    let cs = cs_str.parse::<i64>().ok()?;
    let ms = if cs_str.len() <= 2 { cs * 10 } else { cs };
    Some(((h * 3600 + m * 60 + s) * 1000) + ms)
}

fn format_srt_timestamp(ms: i64) -> String {
    let clamped = ms.max(0);
    let hours = clamped / 3_600_000;
    let minutes = (clamped % 3_600_000) / 60_000;
    let seconds = (clamped % 60_000) / 1_000;
    let millis = clamped % 1_000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}
