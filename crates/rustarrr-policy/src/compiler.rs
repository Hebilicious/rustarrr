use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use regex::Regex;
use serde_json::Value as JsonValue;

use crate::error::{PolicyError, PolicyResult};
use crate::types::{AppDialect, CfSpecification, CompiledRulePack, CustomFormatSpec, RulePackSpec};

const GIB_BYTES: f64 = 1_073_741_824.0;

pub const CF_HELPERS_REGO: &str = r#"package rustarrr.cf_helpers

import rego.v1

known_web_anime_groups := {
    "subsplease",
    "erai-raws",
    "horriblesubs",
    "ember",
    "judas",
    "asw",
    "subsplus+",
    "toonshub",
    "varyg",
    "dkb",
}

lower_release_group := lower(input.release.release_group) if {
    is_string(input.release.release_group)
    input.release.release_group != ""
} else := ""

is_known_web_anime_group if {
    lower_release_group in known_web_anime_groups
}

is_original_language_missing if {
    is_string(input.original_language)
    input.original_language != ""
    input.original_language != "unknown"
    count(input.release.languages) > 0
    not input.original_language in input.release.languages
}

title_matches(pattern) if {
    regex.match(pattern, input.release.raw_title)
}

group_matches(pattern) if {
    is_string(input.release.release_group)
    input.release.release_group != ""
    regex.match(pattern, input.release.release_group)
}

edition_matches(pattern) if {
    is_string(input.release.edition)
    input.release.edition != ""
    regex.match(pattern, input.release.edition)
}

source_matches("radarr", "bluray") if {
    input.release.source in {"bluray", "bluray_remux", "br_disk"}
}

source_matches("radarr", "tv") if {
    input.release.source in {"tv", "tv_raw"}
}

source_matches(_, "bluray_raw") if {
    input.release.source == "bluray_remux"
}

source_matches(_, "tv_raw") if {
    input.release.source == "tv_raw"
}

source_matches("radarr", target) if {
    not target in {"bluray", "tv", "tv_raw", "bluray_raw"}
    input.release.source == target
}

source_matches("sonarr", target) if {
    not target in {"tv_raw", "bluray_raw"}
    input.release.source == target
}

resolution_matches(target_px) if {
    input.release.resolution_px == target_px
}

modifier_matches(target) if {
    input.release.quality_modifier == target
}

release_type_matches(target) if {
    input.release.release_type == target
}

size_matches(0, 0) if {
    is_number(input.release.size_bytes)
}

size_matches(min_b, 0) if {
    min_b > 0
    is_number(input.release.size_bytes)
    input.release.size_bytes >= min_b
}

size_matches(0, max_b) if {
    max_b > 0
    is_number(input.release.size_bytes)
    input.release.size_bytes <= max_b
}

size_matches(min_b, max_b) if {
    min_b > 0
    max_b > 0
    is_number(input.release.size_bytes)
    input.release.size_bytes >= min_b
    input.release.size_bytes <= max_b
}

year_matches(0, 0) if {
    is_number(input.release.year)
}

year_matches(min_y, 0) if {
    min_y > 0
    is_number(input.release.year)
    input.release.year >= min_y
}

year_matches(0, max_y) if {
    max_y > 0
    is_number(input.release.year)
    input.release.year <= max_y
}

year_matches(min_y, max_y) if {
    min_y > 0
    max_y > 0
    is_number(input.release.year)
    input.release.year >= min_y
    input.release.year <= max_y
}

indexer_flag_matches(flag) if {
    some present in input.indexer_flags
    present == flag
}

language_matches("original", _, false) if {
    is_string(input.original_language)
    input.original_language != ""
    input.original_language != "unknown"
    some lang in input.languages
    lang == input.original_language
}

language_matches("original", _, true) if {
    is_string(input.original_language)
    input.original_language != ""
    input.original_language != "unknown"
    some lang in input.languages
    lang != input.original_language
}

language_matches("original", _, true) if {
    input.original_language == null
    some lang in input.languages
    lang != ""
}

language_matches("any", _, false) := true

language_matches("unknown", _, false) if {
    count(input.languages) == 0
}

language_matches("unknown", _, false) if {
    some lang in input.languages
    lang == "unknown"
}

language_matches("unknown", _, true) if {
    some lang in input.languages
    lang != "unknown"
}

language_matches("multi", _, false) if {
    count(input.languages) >= 2
}

language_matches("multi", _, false) if {
    some lang in input.languages
    lang == "multi"
}

language_matches("multi", _, true) if {
    count(input.languages) == 1
    not "multi" in input.languages
}

language_matches("named", target, false) if {
    some lang in input.languages
    lang == target
}

language_matches("named", target, true) if {
    some lang in input.languages
    lang != target
}
"#;

pub fn compile_custom_formats(cfs: &[CustomFormatSpec]) -> PolicyResult<String> {
    compile_custom_formats_scoped("default", cfs)
}

pub fn compile_rule_pack(pack: &RulePackSpec) -> PolicyResult<CompiledRulePack> {
    let rego_source = compile_custom_formats_scoped(&pack.id, &pack.custom_formats)?;
    Ok(CompiledRulePack {
        id: pack.id.clone(),
        name: pack.name.clone(),
        version: pack.version.clone(),
        rego_source,
        default_scores: pack.default_scores.clone(),
    })
}

pub(crate) fn compile_custom_formats_scoped(
    scope: &str,
    cfs: &[CustomFormatSpec],
) -> PolicyResult<String> {
    let mut seen_names = BTreeSet::new();
    for cf in cfs {
        if !seen_names.insert(cf.name.as_str()) {
            return Err(PolicyError::DuplicateCustomFormat {
                name: cf.name.clone(),
            });
        }
    }

    let mut out = String::new();
    out.push_str("package rustarrr.cf\n\n");
    out.push_str("import rego.v1\n");
    out.push_str("import data.rustarrr.cf_helpers as h\n");
    out.push_str("import data.rustarrr.rules as r\n\n");

    let mut emitted_any_cf = false;

    for cf in cfs {
        if cf.specifications.is_empty() {
            continue;
        }
        emitted_any_cf = true;
        let cf_id = fnv1a_hex(scope, &cf.name);

        let mut groups: BTreeMap<&str, Vec<(usize, &CfSpecification)>> = BTreeMap::new();
        for (idx, spec) in cf.specifications.iter().enumerate() {
            groups
                .entry(spec.implementation.as_str())
                .or_default()
                .push((idx, spec));
        }

        let mut cf_body_lines: Vec<String> = Vec::new();
        let mut helper_rules: Vec<String> = Vec::new();

        for (group_idx, (_impl_name, specs)) in groups.into_iter().enumerate() {
            let mut required_exprs: Vec<Vec<String>> = Vec::new();
            let mut optional_exprs: Vec<Vec<String>> = Vec::new();

            for (spec_idx, spec) in specs {
                let raw_lines = compile_spec_lines(cf.app, &cf.name, spec)?;
                let eval_lines = if spec.negate {
                    if raw_lines.len() == 1 {
                        vec![format!("not {}", raw_lines[0])]
                    } else {
                        let raw_rule = format!("_cf_{cf_id}_s{spec_idx}_raw");
                        let joined = raw_lines.join("\n    ");
                        helper_rules.push(format!("{raw_rule} if {{\n    {joined}\n}}\n"));
                        vec![format!("not {raw_rule}")]
                    }
                } else {
                    raw_lines
                };

                if spec.required {
                    required_exprs.push(eval_lines);
                } else {
                    optional_exprs.push(eval_lines);
                }
            }

            for lines in required_exprs {
                cf_body_lines.extend(lines);
            }

            if !optional_exprs.is_empty() {
                if optional_exprs.len() == 1 {
                    cf_body_lines.extend(optional_exprs.remove(0));
                } else {
                    let group_rule = format!("_cf_{cf_id}_g{group_idx}_any");
                    for opt_lines in optional_exprs {
                        let joined = opt_lines.join("\n    ");
                        helper_rules.push(format!("{group_rule} if {{\n    {joined}\n}}\n"));
                    }
                    cf_body_lines.push(group_rule);
                }
            }
        }

        let cf_name_lit = rego_string(&cf.name)?;
        writeln!(out, "cf_matched contains {cf_name_lit} if {{").expect("write to String");
        for line in cf_body_lines {
            writeln!(out, "    {line}").expect("write to String");
        }
        out.push_str("}\n\n");

        for helper in helper_rules {
            out.push_str(&helper);
            out.push('\n');
        }
    }

    if !emitted_any_cf {
        let sentinel = format!("_empty_{}", fnv1a_hex(scope, ""));
        writeln!(
            out,
            "cf_matched contains {sentinel} if {{\n    false\n    {sentinel} := \"\"\n}}\n"
        )
        .expect("write to String");
    }

    Ok(out)
}

fn compile_spec_lines(
    dialect: AppDialect,
    cf_name: &str,
    spec: &CfSpecification,
) -> PolicyResult<Vec<String>> {
    match spec.implementation.as_str() {
        "ReleaseTitleSpecification" => {
            let pattern = case_insensitive_regex(cf_name, spec)?;
            let lit = rego_string(&pattern)?;
            Ok(vec![format!("h.title_matches({lit})")])
        }
        "ReleaseGroupSpecification" => {
            let pattern = case_insensitive_regex(cf_name, spec)?;
            let lit = rego_string(&pattern)?;
            Ok(vec![format!("h.group_matches({lit})")])
        }
        "EditionSpecification" => {
            let pattern = case_insensitive_regex(cf_name, spec)?;
            let lit = rego_string(&pattern)?;
            Ok(vec![format!("h.edition_matches({lit})")])
        }
        "SourceSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let target = resolve_source_value(dialect, raw)?;
            let expr = match (dialect, target) {
                (AppDialect::Radarr, "bluray") => {
                    r#"r.source_in(["bluray", "bluray_remux", "br_disk"])"#.to_owned()
                }
                (AppDialect::Radarr, "tv") => r#"r.source_in(["tv", "tv_raw"])"#.to_owned(),
                _ => {
                    let t_lit = rego_string(target)?;
                    format!("r.source_matches({t_lit})")
                }
            };
            Ok(vec![expr])
        }
        "ResolutionSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let px = resolve_resolution_value(cf_name, spec, raw)?;
            Ok(vec![format!("h.resolution_matches({px})")])
        }
        "QualityModifierSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let modifier = resolve_quality_modifier(raw)?;
            let m_lit = rego_string(modifier)?;
            Ok(vec![format!("h.modifier_matches({m_lit})")])
        }
        "ReleaseTypeSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let release_type = resolve_release_type(raw)?;
            let rt_lit = rego_string(release_type)?;
            Ok(vec![format!("h.release_type_matches({rt_lit})")])
        }
        "LanguageSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let except = spec
                .fields
                .get("exceptLanguage")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let (mode, lang) = resolve_language_value(dialect, cf_name, spec, raw)?;
            let mode_lit = rego_string(mode)?;
            let lang_lit = rego_string(&lang)?;
            Ok(vec![format!(
                "h.language_matches({mode_lit}, {lang_lit}, {except})"
            )])
        }
        "IndexerFlagSpecification" => {
            let raw = require_field(cf_name, spec, "value")?;
            let flags = resolve_indexer_flags(dialect, cf_name, spec, raw)?;
            flags
                .into_iter()
                .map(|flag| {
                    let lit = rego_string(&flag)?;
                    Ok(format!("h.indexer_flag_matches({lit})"))
                })
                .collect()
        }
        "SizeSpecification" => {
            let min_gib = optional_f64_field(cf_name, spec, "min")?;
            let max_gib = optional_f64_field(cf_name, spec, "max")?;
            if min_gib < 0.0 || max_gib < 0.0 {
                return Err(PolicyError::InvalidSpecField {
                    cf_name: cf_name.to_owned(),
                    spec_name: spec.name.clone(),
                    field: "min/max".to_owned(),
                    message: "size bounds must be non-negative".to_owned(),
                });
            }
            let min_bytes = (min_gib * GIB_BYTES).round() as u64;
            let max_bytes = (max_gib * GIB_BYTES).round() as u64;
            Ok(vec![format!("h.size_matches({min_bytes}, {max_bytes})")])
        }
        "YearSpecification" => {
            let min_year = optional_u64_field(cf_name, spec, "min")?;
            let max_year = optional_u64_field(cf_name, spec, "max")?;
            Ok(vec![format!("h.year_matches({min_year}, {max_year})")])
        }
        other => Err(PolicyError::UnsupportedSpecification {
            cf_name: cf_name.to_owned(),
            implementation: other.to_owned(),
        }),
    }
}

fn require_field<'a>(
    cf_name: &str,
    spec: &'a CfSpecification,
    field: &str,
) -> PolicyResult<&'a JsonValue> {
    spec.fields
        .get(field)
        .ok_or_else(|| PolicyError::InvalidSpecField {
            cf_name: cf_name.to_owned(),
            spec_name: spec.name.clone(),
            field: field.to_owned(),
            message: "missing required field".to_owned(),
        })
}

fn optional_f64_field(cf_name: &str, spec: &CfSpecification, field: &str) -> PolicyResult<f64> {
    match spec.fields.get(field) {
        None | Some(JsonValue::Null) => Ok(0.0),
        Some(v) => v.as_f64().ok_or_else(|| PolicyError::InvalidSpecField {
            cf_name: cf_name.to_owned(),
            spec_name: spec.name.clone(),
            field: field.to_owned(),
            message: format!("expected number, got {v}"),
        }),
    }
}

fn optional_u64_field(cf_name: &str, spec: &CfSpecification, field: &str) -> PolicyResult<u64> {
    match spec.fields.get(field) {
        None | Some(JsonValue::Null) => Ok(0),
        Some(v) => v.as_u64().ok_or_else(|| PolicyError::InvalidSpecField {
            cf_name: cf_name.to_owned(),
            spec_name: spec.name.clone(),
            field: field.to_owned(),
            message: format!("expected non-negative integer, got {v}"),
        }),
    }
}

fn case_insensitive_regex(cf_name: &str, spec: &CfSpecification) -> PolicyResult<String> {
    let raw = require_field(cf_name, spec, "value")?;
    let pattern = raw.as_str().ok_or_else(|| PolicyError::InvalidSpecField {
        cf_name: cf_name.to_owned(),
        spec_name: spec.name.clone(),
        field: "value".to_owned(),
        message: format!("expected regex string, got {raw}"),
    })?;
    let wrapped = format!("(?i:(?:{pattern}))");
    Regex::new(&wrapped).map_err(|source| PolicyError::InvalidRegex {
        cf_name: cf_name.to_owned(),
        spec_name: spec.name.clone(),
        pattern: pattern.to_owned(),
        source,
    })?;
    Ok(wrapped)
}

pub fn resolve_source_value(dialect: AppDialect, raw: &JsonValue) -> PolicyResult<&'static str> {
    if let Some(id) = raw.as_i64() {
        return match (dialect, id) {
            (AppDialect::Radarr, 0) => Ok("unknown"),
            (AppDialect::Radarr, 1) => Ok("cam"),
            (AppDialect::Radarr, 2) => Ok("telesync"),
            (AppDialect::Radarr, 3) => Ok("telecine"),
            (AppDialect::Radarr, 4) => Ok("workprint"),
            (AppDialect::Radarr, 5) => Ok("dvd"),
            (AppDialect::Radarr, 6) => Ok("tv"),
            (AppDialect::Radarr, 7) => Ok("web_dl"),
            (AppDialect::Radarr, 8) => Ok("web_rip"),
            (AppDialect::Radarr, 9) => Ok("bluray"),
            (AppDialect::Sonarr, 0) => Ok("unknown"),
            (AppDialect::Sonarr, 1) => Ok("tv"),
            (AppDialect::Sonarr, 2) => Ok("tv_raw"),
            (AppDialect::Sonarr, 3) => Ok("web_dl"),
            (AppDialect::Sonarr, 4) => Ok("web_rip"),
            (AppDialect::Sonarr, 5) => Ok("dvd"),
            (AppDialect::Sonarr, 6) => Ok("bluray"),
            (AppDialect::Sonarr, 7) => Ok("bluray_remux"),
            _ => Err(PolicyError::UnknownSourceValue {
                dialect: dialect.as_str(),
                value: id.to_string(),
            }),
        };
    }

    if let Some(s) = raw.as_str() {
        let normalized = normalize_token(s);
        return match normalized.as_str() {
            "unknown" => Ok("unknown"),
            "cam" => Ok("cam"),
            "telesync" => Ok("telesync"),
            "telecine" => Ok("telecine"),
            "workprint" => Ok("workprint"),
            "dvd" => Ok("dvd"),
            "tv" | "television" => Ok("tv"),
            "tvraw" | "televisionraw" => Ok("tv_raw"),
            "web" | "webdl" => Ok("web_dl"),
            "webrip" => Ok("web_rip"),
            "bluray" => Ok("bluray"),
            "blurayraw" | "blurayremux" => Ok("bluray_remux"),
            "brdisk" => Ok("br_disk"),
            _ => Err(PolicyError::UnknownSourceValue {
                dialect: dialect.as_str(),
                value: s.to_owned(),
            }),
        };
    }

    Err(PolicyError::UnknownSourceValue {
        dialect: dialect.as_str(),
        value: raw.to_string(),
    })
}

fn resolve_resolution_value(
    cf_name: &str,
    spec: &CfSpecification,
    raw: &JsonValue,
) -> PolicyResult<u32> {
    if let Some(n) = raw.as_u64() {
        return u32::try_from(n).map_err(|_| PolicyError::InvalidSpecField {
            cf_name: cf_name.to_owned(),
            spec_name: spec.name.clone(),
            field: "value".to_owned(),
            message: format!("resolution out of range: {n}"),
        });
    }
    if let Some(s) = raw.as_str() {
        let normalized = normalize_token(s);
        return match normalized.as_str() {
            "0" | "unknown" => Ok(0),
            "360" | "360p" | "r360p" => Ok(360),
            "480" | "480p" | "sd480" | "r480p" => Ok(480),
            "540" | "540p" | "r540p" => Ok(540),
            "576" | "576p" | "sd576" | "r576p" => Ok(576),
            "720" | "720p" | "hd720" | "r720p" => Ok(720),
            "1080" | "1080p" | "fhd1080" | "r1080p" => Ok(1080),
            "2160" | "2160p" | "uhd2160" | "r2160p" | "4k" => Ok(2160),
            _ => Err(PolicyError::InvalidSpecField {
                cf_name: cf_name.to_owned(),
                spec_name: spec.name.clone(),
                field: "value".to_owned(),
                message: format!("unknown resolution `{s}`"),
            }),
        };
    }
    Err(PolicyError::InvalidSpecField {
        cf_name: cf_name.to_owned(),
        spec_name: spec.name.clone(),
        field: "value".to_owned(),
        message: format!("expected resolution integer or string, got {raw}"),
    })
}

fn resolve_quality_modifier(raw: &JsonValue) -> PolicyResult<&'static str> {
    if let Some(id) = raw.as_i64() {
        return match id {
            0 => Ok("none"),
            1 => Ok("regional"),
            2 => Ok("screener"),
            3 => Ok("rawhd"),
            4 => Ok("brdisk"),
            5 => Ok("remux"),
            _ => Err(PolicyError::UnknownQualityModifier {
                value: id.to_string(),
            }),
        };
    }
    if let Some(s) = raw.as_str() {
        let normalized = normalize_token(s);
        return match normalized.as_str() {
            "none" => Ok("none"),
            "regional" => Ok("regional"),
            "screener" | "dvdscr" => Ok("screener"),
            "rawhd" => Ok("rawhd"),
            "brdisk" => Ok("brdisk"),
            "remux" => Ok("remux"),
            _ => Err(PolicyError::UnknownQualityModifier {
                value: s.to_owned(),
            }),
        };
    }
    Err(PolicyError::UnknownQualityModifier {
        value: raw.to_string(),
    })
}

fn resolve_release_type(raw: &JsonValue) -> PolicyResult<&'static str> {
    if let Some(id) = raw.as_i64() {
        return match id {
            0 => Ok("unknown"),
            1 => Ok("single_episode"),
            2 => Ok("multi_episode"),
            3 => Ok("season_pack"),
            _ => Err(PolicyError::UnknownReleaseType {
                value: id.to_string(),
            }),
        };
    }
    if let Some(s) = raw.as_str() {
        let normalized = normalize_token(s);
        return match normalized.as_str() {
            "unknown" => Ok("unknown"),
            "movie" => Ok("movie"),
            "singleepisode" => Ok("single_episode"),
            "multiepisode" => Ok("multi_episode"),
            "seasonpack" => Ok("season_pack"),
            _ => Err(PolicyError::UnknownReleaseType {
                value: s.to_owned(),
            }),
        };
    }
    Err(PolicyError::UnknownReleaseType {
        value: raw.to_string(),
    })
}

fn resolve_language_value(
    dialect: AppDialect,
    cf_name: &str,
    spec: &CfSpecification,
    raw: &JsonValue,
) -> PolicyResult<(&'static str, String)> {
    if let Some(id) = raw.as_i64() {
        return match id {
            -2 => Ok(("original", String::new())),
            -1 => Ok(("any", String::new())),
            0 => Ok(("unknown", String::new())),
            -3 => Ok(("multi", String::new())),
            id => servarr_language_by_id(dialect, id)
                .map(|name| ("named", name.to_ascii_lowercase()))
                .ok_or_else(|| PolicyError::InvalidSpecField {
                    cf_name: cf_name.to_owned(),
                    spec_name: spec.name.clone(),
                    field: "value".to_owned(),
                    message: format!("unknown {} language id `{id}`", dialect.as_str()),
                }),
        };
    }

    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        let lowered = trimmed.to_ascii_lowercase();
        return match lowered.as_str() {
            "original" => Ok(("original", String::new())),
            "any" => Ok(("any", String::new())),
            "unknown" => Ok(("unknown", String::new())),
            "multi" | "multilingual" => Ok(("multi", String::new())),
            "" => Err(PolicyError::InvalidSpecField {
                cf_name: cf_name.to_owned(),
                spec_name: spec.name.clone(),
                field: "value".to_owned(),
                message: "language name must not be empty".to_owned(),
            }),
            _ => Ok(("named", lowered)),
        };
    }

    Err(PolicyError::InvalidSpecField {
        cf_name: cf_name.to_owned(),
        spec_name: spec.name.clone(),
        field: "value".to_owned(),
        message: format!("expected language id or name, got {raw}"),
    })
}

fn servarr_language_by_id(dialect: AppDialect, id: i64) -> Option<&'static str> {
    match id {
        1 => Some("English"),
        2 => Some("French"),
        3 => Some("Spanish"),
        4 => Some("German"),
        5 => Some("Italian"),
        6 => Some("Danish"),
        7 => Some("Dutch"),
        8 => Some("Japanese"),
        9 => Some("Icelandic"),
        10 => Some("Chinese"),
        11 => Some("Russian"),
        12 => Some("Polish"),
        13 => Some("Vietnamese"),
        14 => Some("Swedish"),
        15 => Some("Norwegian"),
        16 => Some("Finnish"),
        17 => Some("Turkish"),
        18 => Some("Portuguese"),
        19 => Some("Flemish"),
        20 => Some("Greek"),
        21 => Some("Korean"),
        22 => Some("Hungarian"),
        23 => Some("Hebrew"),
        24 => Some("Lithuanian"),
        25 => Some("Czech"),
        _ => match dialect {
            AppDialect::Radarr => radarr_language_by_id(id),
            AppDialect::Sonarr => sonarr_language_by_id(id),
        },
    }
}

fn radarr_language_by_id(id: i64) -> Option<&'static str> {
    match id {
        26 => Some("Hindi"),
        27 => Some("Romanian"),
        28 => Some("Thai"),
        29 => Some("Bulgarian"),
        30 => Some("Portuguese (Brazil)"),
        31 => Some("Arabic"),
        32 => Some("Ukrainian"),
        33 => Some("Persian"),
        34 => Some("Bengali"),
        35 => Some("Slovak"),
        36 => Some("Latvian"),
        37 => Some("Spanish (Latino)"),
        38 => Some("Catalan"),
        39 => Some("Croatian"),
        40 => Some("Serbian"),
        41 => Some("Bosnian"),
        42 => Some("Estonian"),
        43 => Some("Tamil"),
        44 => Some("Indonesian"),
        45 => Some("Telugu"),
        46 => Some("Macedonian"),
        47 => Some("Slovenian"),
        48 => Some("Malayalam"),
        49 => Some("Kannada"),
        50 => Some("Albanian"),
        51 => Some("Afrikaans"),
        52 => Some("Marathi"),
        53 => Some("Tagalog"),
        54 => Some("Urdu"),
        55 => Some("Romansh"),
        56 => Some("Mongolian"),
        57 => Some("Georgian"),
        58 => Some("Irish"),
        _ => None,
    }
}

fn sonarr_language_by_id(id: i64) -> Option<&'static str> {
    match id {
        26 => Some("Arabic"),
        27 => Some("Hindi"),
        28 => Some("Bulgarian"),
        29 => Some("Malayalam"),
        30 => Some("Ukrainian"),
        31 => Some("Slovak"),
        32 => Some("Thai"),
        33 => Some("Portuguese (Brazil)"),
        34 => Some("Spanish (Latino)"),
        35 => Some("Romanian"),
        36 => Some("Latvian"),
        37 => Some("Persian"),
        38 => Some("Catalan"),
        39 => Some("Croatian"),
        40 => Some("Serbian"),
        41 => Some("Bosnian"),
        42 => Some("Estonian"),
        43 => Some("Tamil"),
        44 => Some("Indonesian"),
        45 => Some("Macedonian"),
        46 => Some("Slovenian"),
        _ => None,
    }
}

fn resolve_indexer_flags(
    dialect: AppDialect,
    cf_name: &str,
    spec: &CfSpecification,
    raw: &JsonValue,
) -> PolicyResult<Vec<String>> {
    if let Some(bits) = raw.as_u64() {
        if bits == 0 {
            return Err(PolicyError::InvalidSpecField {
                cf_name: cf_name.to_owned(),
                spec_name: spec.name.clone(),
                field: "value".to_owned(),
                message: "indexer flag bitmask must be non-zero".to_owned(),
            });
        }
        const RADARR_FLAG_BITS: &[(u64, &str)] = &[
            (1, "freeleech"),
            (2, "halfleech"),
            (4, "double_upload"),
            (8, "ptp_golden"),
            (16, "ptp_approved"),
            (32, "internal"),
            (128, "scene"),
            (256, "freeleech75"),
            (512, "freeleech25"),
            (2048, "nuked"),
        ];
        const SONARR_FLAG_BITS: &[(u64, &str)] = &[
            (1, "freeleech"),
            (2, "halfleech"),
            (4, "double_upload"),
            (8, "internal"),
            (16, "scene"),
            (32, "freeleech75"),
            (64, "freeleech25"),
            (128, "nuked"),
        ];
        let table = match dialect {
            AppDialect::Radarr => RADARR_FLAG_BITS,
            AppDialect::Sonarr => SONARR_FLAG_BITS,
        };
        let mut out = Vec::new();
        let mut remaining = bits;
        for &(mask, name) in table {
            if remaining & mask != 0 {
                out.push(name.to_owned());
                remaining &= !mask;
            }
        }
        if remaining != 0 {
            out.push(format!("bit_{remaining}"));
        }
        return Ok(out);
    }

    if let Some(s) = raw.as_str() {
        let normalized = normalize_flag_name(s);
        if normalized.is_empty() {
            return Err(PolicyError::InvalidSpecField {
                cf_name: cf_name.to_owned(),
                spec_name: spec.name.clone(),
                field: "value".to_owned(),
                message: "indexer flag name must not be empty".to_owned(),
            });
        }
        return Ok(vec![normalized]);
    }

    Err(PolicyError::InvalidSpecField {
        cf_name: cf_name.to_owned(),
        spec_name: spec.name.clone(),
        field: "value".to_owned(),
        message: format!("expected indexer flag integer or string, got {raw}"),
    })
}

pub(crate) fn normalize_flag_name(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let compact: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match compact.as_str() {
        "gfreeleech" | "freeleech" => "freeleech".to_owned(),
        "ghalfleech" | "halfleech" => "halfleech".to_owned(),
        "gdoubleupload" | "doubleupload" => "double_upload".to_owned(),
        "ptpgolden" => "ptp_golden".to_owned(),
        "ptpapproved" => "ptp_approved".to_owned(),
        "ginternal" | "internal" => "internal".to_owned(),
        "gscene" | "scene" => "scene".to_owned(),
        "gfreeleech75" | "freeleech75" => "freeleech75".to_owned(),
        "gfreeleech25" | "freeleech25" => "freeleech25".to_owned(),
        "gnuked" | "nuked" => "nuked".to_owned(),
        _ => trimmed,
    }
}

fn normalize_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn rego_string(value: &str) -> PolicyResult<String> {
    Ok(serde_json::to_string(value)?)
}

fn fnv1a_hex(scope: &str, name: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in scope
        .bytes()
        .chain(std::iter::once(0xff))
        .chain(name.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
