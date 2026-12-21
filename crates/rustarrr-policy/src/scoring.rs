use std::collections::BTreeMap;

use regorus::{CompiledPolicy, PolicyModule, Value as RegoValue};
use rustarrr_domain::{PolicyDecision, ReleaseType, RuleScore};
use serde::{Deserialize, Serialize};

use crate::compiler::{
    CF_HELPERS_REGO, compile_custom_formats_scoped, compile_rule_pack, normalize_flag_name,
};
use crate::error::{PolicyError, PolicyResult};
use crate::types::{
    CompiledRulePack, CustomFormatSpec, MultiSeasonPolicy, NativeQualityProfile,
    ProperUpgradePolicy, QualityProfile, ReleaseEvaluationInput, RulePackSpec, ScoringMode,
};

pub const SCORING_POLICY_REGO: &str = r#"package rustarrr.scoring

import rego.v1

_normalize_quality_name(name) := "remux-1080p" if {
    trim_space(name) == "bluray-1080p remux"
} else := "remux-2160p" if {
    trim_space(name) == "bluray-2160p remux"
} else := trim_space(name)

effective_source := data.rustarrr.rules.effective_source

_resolution_label(480) := "480p"

_resolution_label(576) := "576p"

_resolution_label(720) := "720p"

_resolution_label(1080) := "1080p"

_resolution_label(2160) := "2160p"

_resolution_label(px) := "unknown" if {
    not px in {480, 576, 720, 1080, 2160}
}

_derived_quality_name("web_dl", px) := sprintf("webdl-%s", [_resolution_label(px)])

_derived_quality_name("web_rip", px) := sprintf("webrip-%s", [_resolution_label(px)])

_derived_quality_name("bluray", px) := sprintf("bluray-%s", [_resolution_label(px)])

_derived_quality_name("bluray_remux", px) := sprintf("remux-%s", [_resolution_label(px)])

_derived_quality_name("tv", px) := "sdtv" if {
    px in {480, 576}
}

_derived_quality_name("tv", px) := sprintf("hdtv-%s", [_resolution_label(px)]) if {
    not px in {480, 576}
}

_derived_quality_name("tv_raw", _) := "raw-hd"

_derived_quality_name("dvd", _) := "dvd"

_derived_quality_name("br_disk", _) := "br-disk"

_derived_quality_name("cam", _) := "cam"

_derived_quality_name("telesync", _) := "telesync"

_derived_quality_name("telecine", _) := "telecine"

_derived_quality_name("workprint", _) := "workprint"

effective_quality_name := _derived_quality_name(effective_source, input.release.resolution_px) if {
    not input.release.quality_name_explicit
    input.release.source == "unknown"
    effective_source != "unknown"
} else := _normalize_quality_name(input.release.quality_name)

_item_matches_quality(item, q_name) if {
    count(item.members) == 0
    _normalize_quality_name(item.name) == q_name
}

_item_matches_quality(item, q_name) if {
    count(item.members) > 0
    some member in item.members
    _normalize_quality_name(member) == q_name
}

_item_matches_cutoff(item, c_name) if {
    _normalize_quality_name(item.name) == c_name
}

_item_matches_cutoff(item, c_name) if {
    some member in item.members
    _normalize_quality_name(member) == c_name
}

_candidate_ranks := [idx |
    some idx, item in input.profile.quality_items
    _item_matches_quality(item, effective_quality_name)
]

candidate_quality_rank := max(_candidate_ranks) if {
    count(_candidate_ranks) > 0
} else := -1

default quality_allowed := false

quality_allowed if {
    candidate_quality_rank >= 0
    input.profile.quality_items[candidate_quality_rank].allowed
}

_cutoff_ranks := [idx |
    is_string(input.profile.cutoff_name)
    input.profile.cutoff_name != ""
    target := _normalize_quality_name(input.profile.cutoff_name)
    some idx, item in input.profile.quality_items
    _item_matches_cutoff(item, target)
]

cutoff_rank := max(_cutoff_ranks) if {
    count(_cutoff_ranks) > 0
} else := -1

_existing_ranks := [idx |
    input.existing != null
    ex_name := _normalize_quality_name(input.existing.quality_name)
    some idx, item in input.profile.quality_items
    _item_matches_quality(item, ex_name)
]

existing_quality_rank := max(_existing_ranks) if {
    count(_existing_ranks) > 0
} else := -1

_quality_weight_rules := [{"rule_name": sprintf("quality:%s", [effective_quality_name]), "score": w}] if {
    input.profile.scoring_mode == "native_attribute_weighted"
    w := input.profile.quality_weights[effective_quality_name]
    w != 0
} else := []

matched_rules := array.concat(
    array.concat(
        [{"rule_name": name, "score": input.profile.format_scores[name]} |
            some name in sort([n | some n in data.rustarrr.cf.cf_matched; _ := input.profile.format_scores[n]])
        ],
        [{"rule_name": pair[0], "score": pair[1]} |
            some pair in sort([[r.rule_name, r.score] | some r in data.rustarrr.rules.rule_scores])
        ],
    ),
    _quality_weight_rules,
)

total_score := sum([r.score | some r in matched_rules])

_same_release_group if {
    input.existing != null
    is_string(input.existing.release_group)
    input.existing.release_group != ""
    is_string(input.release.release_group)
    input.release.release_group != ""
    lower(input.existing.release_group) == lower(input.release.release_group)
}

_is_revision_upgrade if {
    input.existing != null
    input.release.revision_rank > input.existing.revision_rank
    input.profile.proper_upgrade_policy == "legacy_any_group"
    candidate_quality_rank == existing_quality_rank
    total_score >= input.existing.cf_score
}

_is_revision_upgrade if {
    input.existing != null
    input.release.revision_rank > input.existing.revision_rank
    input.profile.proper_upgrade_policy == "same_group_or_higher_score"
    _same_release_group
    candidate_quality_rank == existing_quality_rank
    total_score >= input.existing.cf_score
}

_is_revision_upgrade if {
    input.existing != null
    input.release.revision_rank > input.existing.revision_rank
    input.profile.proper_upgrade_policy == "same_group_or_higher_score"
    total_score > input.existing.cf_score
}

_is_revision_upgrade if {
    input.existing != null
    input.release.revision_rank > input.existing.revision_rank
    input.profile.proper_upgrade_policy == "higher_score_only"
    total_score > input.existing.cf_score
}

_is_score_driven if {
    input.profile.scoring_mode == "native_attribute_weighted"
}

_native_cutoff_met if {
    cutoff_rank >= 0
    existing_quality_rank >= cutoff_rank
    input.existing.cf_score >= input.profile.cutoff_format_score
}

_native_cutoff_met if {
    cutoff_rank < 0
    input.existing.cf_score >= input.profile.cutoff_format_score
}

_pack_seasons := {s | some s in input.release.seasons}

_wanted_seasons := {s | some s in input.wanted_seasons}

_check_season_pack if {
    count(_wanted_seasons) > 0
    input.release.release_type == "season_pack"
    count(_pack_seasons) > 0
}

_rej_pairs contains [1, "quality_not_allowed"] if {
    not quality_allowed
}

_rej_pairs contains [2, "below_min_format_score"] if {
    total_score < input.profile.min_format_score
}

_rej_pairs contains [3, "upgrades_not_allowed"] if {
    input.existing != null
    not input.profile.upgrade_allowed
}

_rej_pairs contains [4, "not_an_upgrade_lower_quality"] if {
    not _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank < existing_quality_rank
}

_rej_pairs contains [5, "quality_cutoff_already_met"] if {
    not _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank > existing_quality_rank
    cutoff_rank >= 0
    existing_quality_rank >= cutoff_rank
}

_rej_pairs contains [6, "cf_score_cutoff_already_met"] if {
    not _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank == existing_quality_rank
    not _is_revision_upgrade
    input.existing.cf_score >= input.profile.cutoff_format_score
}

_rej_pairs contains [6, "cf_score_cutoff_already_met"] if {
    _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    not _is_revision_upgrade
    _native_cutoff_met
}

_rej_pairs contains [7, "not_an_upgrade_cf_score"] if {
    not _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank == existing_quality_rank
    not _is_revision_upgrade
    input.existing.cf_score < input.profile.cutoff_format_score
    total_score - input.existing.cf_score < input.profile.min_upgrade_format_score
}

_rej_pairs contains [7, "not_an_upgrade_cf_score"] if {
    _is_score_driven
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    not _is_revision_upgrade
    not _native_cutoff_met
    total_score - input.existing.cf_score < input.profile.min_upgrade_format_score
}

_rej_pairs contains [8, "pack_no_wanted_seasons"] if {
    _check_season_pack
    count(_pack_seasons & _wanted_seasons) == 0
}

_rej_pairs contains [9, "pack_contains_unwanted_seasons"] if {
    _check_season_pack
    input.profile.multi_season_policy in {"all_contained_wanted", "exact_match"}
    count(_pack_seasons & _wanted_seasons) > 0
    count(_pack_seasons - _wanted_seasons) > 0
}

_rej_pairs contains [10, "pack_missing_wanted_seasons"] if {
    _check_season_pack
    input.profile.multi_season_policy == "exact_match"
    count(_pack_seasons & _wanted_seasons) > 0
    count(_wanted_seasons - _pack_seasons) > 0
}

_rej_pairs contains [99, r] if {
    some r in data.rustarrr.rules.custom_rejections
}

rejections := [pair[1] | some pair in sort([p | some p in _rej_pairs])]

decision := result if {
    rules := matched_rules
    score := total_score
    rejs := rejections
    result := {
        "accepted": count(rejs) == 0,
        "total_score": score,
        "matched_rules": rules,
        "rejections": rejs,
        "effective_quality_name": effective_quality_name,
    }
}
"#;

const CF_BASE_REGO: &str = r#"package rustarrr.cf

import rego.v1

cf_matched contains _empty_cf if {
    false
    _empty_cf := ""
}
"#;

const RULES_BASE_REGO: &str = r#"package rustarrr.rules

import rego.v1

rule_scores contains _empty_score if {
    false
    _empty_score := {"rule_name": "", "score": 0}
}

custom_rejections contains _empty_rej if {
    false
    _empty_rej := ""
}

source_overrides contains _empty_src if {
    false
    _empty_src := ""
}

effective_source := src if {
    input.release.source == "unknown"
    count(source_overrides) > 0
    src := sort([s | some s in source_overrides])[0]
} else := input.release.source

source_matches(target) if {
    effective_source == target
}

source_in(targets) if {
    some target in targets
    effective_source == target
}
"#;

const SCORING_ENTRYPOINT: &str = "data.rustarrr.scoring.decision";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegoModuleSource {
    pub id: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct ScoringEngine {
    compiled: CompiledPolicy,
}

impl ScoringEngine {
    pub fn from_custom_formats(cfs: &[CustomFormatSpec]) -> PolicyResult<Self> {
        let cf_rego = compile_custom_formats_scoped("custom_formats", cfs)?;
        Self::from_rego_modules(vec![RegoModuleSource {
            id: "custom_formats.rego".to_owned(),
            content: cf_rego,
        }])
    }

    pub fn from_rule_packs(packs: &[RulePackSpec]) -> PolicyResult<Self> {
        let compiled_packs: Vec<CompiledRulePack> = packs
            .iter()
            .map(compile_rule_pack)
            .collect::<PolicyResult<_>>()?;
        Self::from_compiled_packs(&compiled_packs)
    }

    pub fn from_compiled_packs(packs: &[CompiledRulePack]) -> PolicyResult<Self> {
        let modules = packs
            .iter()
            .map(|pack| RegoModuleSource {
                id: format!("pack_{}.rego", pack.id),
                content: pack.rego_source.clone(),
            })
            .collect();
        Self::from_rego_modules(modules)
    }

    pub fn from_rego_modules(user_modules: Vec<RegoModuleSource>) -> PolicyResult<Self> {
        let mut rego_modules = Vec::with_capacity(user_modules.len() + 4);
        rego_modules.push(PolicyModule {
            id: "rustarrr_cf_helpers.rego".into(),
            content: CF_HELPERS_REGO.into(),
        });
        rego_modules.push(PolicyModule {
            id: "rustarrr_cf_base.rego".into(),
            content: CF_BASE_REGO.into(),
        });
        rego_modules.push(PolicyModule {
            id: "rustarrr_rules_base.rego".into(),
            content: RULES_BASE_REGO.into(),
        });
        rego_modules.push(PolicyModule {
            id: "rustarrr_scoring.rego".into(),
            content: SCORING_POLICY_REGO.into(),
        });
        for module in &user_modules {
            rego_modules.push(PolicyModule {
                id: module.id.clone().into(),
                content: module.content.clone().into(),
            });
        }

        let compiled = regorus::compile_policy_with_entrypoint(
            RegoValue::new_object(),
            &rego_modules,
            SCORING_ENTRYPOINT.into(),
        )
        .map_err(|err| PolicyError::RegoCompile(err.to_string()))?;

        Ok(Self { compiled })
    }

    pub fn evaluate(
        &self,
        profile: &QualityProfile,
        input: &ReleaseEvaluationInput,
    ) -> PolicyResult<PolicyDecision> {
        self.evaluate_with_quality(profile, input)
            .map(|(decision, _)| decision)
    }

    pub fn evaluate_with_quality(
        &self,
        profile: &QualityProfile,
        input: &ReleaseEvaluationInput,
    ) -> PolicyResult<(PolicyDecision, String)> {
        let empty_weights = BTreeMap::new();
        let wire = build_wire_input(
            profile,
            ScoringMode::QualityFirst,
            ProperUpgradePolicy::LegacyAnyGroup,
            MultiSeasonPolicy::AllContainedWanted,
            &empty_weights,
            false,
            input,
        );
        self.eval_wire_with_quality(&wire)
    }

    pub fn evaluate_native(
        &self,
        profile: &NativeQualityProfile,
        input: &ReleaseEvaluationInput,
    ) -> PolicyResult<PolicyDecision> {
        self.evaluate_native_with_quality(profile, input)
            .map(|(decision, _)| decision)
    }

    pub fn evaluate_native_with_quality(
        &self,
        profile: &NativeQualityProfile,
        input: &ReleaseEvaluationInput,
    ) -> PolicyResult<(PolicyDecision, String)> {
        let proper_upgrade_policy = profile
            .proper_upgrade_policy
            .unwrap_or_else(|| ProperUpgradePolicy::default_for_mode(profile.scoring_mode));
        let wire = build_wire_input(
            &profile.profile,
            profile.scoring_mode,
            proper_upgrade_policy,
            profile.multi_season_policy,
            &profile.quality_weights,
            true,
            input,
        );
        self.eval_wire_with_quality(&wire)
    }

    fn eval_wire_with_quality(
        &self,
        wire: &WireEvalInput,
    ) -> PolicyResult<(PolicyDecision, String)> {
        let input_json = serde_json::to_string(wire)?;
        let rego_input = RegoValue::from_json_str(&input_json)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result = self
            .compiled
            .eval_with_input(rego_input)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result_json = result
            .to_json_str()
            .map_err(|err| PolicyError::InvalidResult(err.to_string()))?;
        let wire_decision: WireDecision = serde_json::from_str(&result_json)?;
        Ok((
            PolicyDecision {
                accepted: wire_decision.accepted,
                total_score: wire_decision.total_score,
                matched_rules: wire_decision.matched_rules,
                rejections: wire_decision.rejections,
            },
            wire_decision.effective_quality_name,
        ))
    }
}

#[derive(Deserialize)]
struct WireDecision {
    accepted: bool,
    total_score: i32,
    matched_rules: Vec<RuleScore>,
    rejections: Vec<String>,
    effective_quality_name: String,
}

#[derive(Serialize)]
struct WireEvalInput {
    dialect: Option<&'static str>,
    release: WireRelease,
    languages: Vec<String>,
    original_language: Option<String>,
    indexer_flags: Vec<String>,
    wanted_seasons: Vec<u32>,
    profile: WireProfile,
    existing: Option<WireExisting>,
}

#[derive(Serialize)]
struct WireRelease {
    raw_title: String,
    release_group: Option<String>,
    edition: Option<String>,
    source: &'static str,
    resolution_px: u32,
    quality_modifier: &'static str,
    release_type: ReleaseType,
    year: Option<u16>,
    size_bytes: Option<u64>,
    video_codec: Option<String>,
    hdr: Vec<String>,
    audio_codec: Option<String>,
    audio_channels: Option<String>,
    languages: Vec<String>,
    embedded_subtitle_languages: Vec<String>,
    seasons: Vec<u32>,
    episodes: Vec<u32>,
    absolute_episodes: Vec<u32>,
    proper: bool,
    repack: bool,
    real: u8,
    revision_rank: u32,
    quality_name: String,
    quality_name_explicit: bool,
}

#[derive(Serialize)]
struct WireQualityItem {
    name: String,
    allowed: bool,
    members: Vec<String>,
}

#[derive(Serialize)]
struct WireProfile {
    name: String,
    scoring_mode: &'static str,
    proper_upgrade_policy: &'static str,
    multi_season_policy: &'static str,
    upgrade_allowed: bool,
    cutoff_name: Option<String>,
    min_format_score: i32,
    cutoff_format_score: i32,
    min_upgrade_format_score: i32,
    quality_items: Vec<WireQualityItem>,
    format_scores: BTreeMap<String, i32>,
    quality_weights: BTreeMap<String, i32>,
}

#[derive(Serialize)]
struct WireExisting {
    quality_name: String,
    cf_score: i32,
    revision_rank: u32,
    release_group: Option<String>,
    embedded_subtitle_languages: Vec<String>,
}

fn normalize_quality_name(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "bluray-1080p remux" => "remux-1080p".to_owned(),
        "bluray-2160p remux" => "remux-2160p".to_owned(),
        _ => lower,
    }
}

fn build_wire_input(
    profile: &QualityProfile,
    scoring_mode: ScoringMode,
    proper_upgrade_policy: ProperUpgradePolicy,
    multi_season_policy: MultiSeasonPolicy,
    quality_weights: &BTreeMap<String, i32>,
    use_canonical_quality_name: bool,
    input: &ReleaseEvaluationInput,
) -> WireEvalInput {
    let modifier = input.effective_modifier();
    let quality_name = if use_canonical_quality_name {
        input.effective_native_quality_name().to_ascii_lowercase()
    } else {
        input.effective_quality_name().to_ascii_lowercase()
    };
    let q = &input.release.quality;
    let revision_rank = compute_revision_rank(q.proper, q.repack, q.real);

    let languages: Vec<String> = input
        .effective_languages()
        .into_iter()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect();

    let original_language = input
        .original_language
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "unknown");

    let indexer_flags = input
        .indexer_flags
        .iter()
        .map(|f| normalize_flag_name(f))
        .filter(|f| !f.is_empty())
        .collect();

    let quality_items = profile
        .items
        .iter()
        .map(|item| WireQualityItem {
            name: item.name.to_ascii_lowercase(),
            allowed: item.allowed,
            members: item
                .items
                .iter()
                .map(|m| m.name.to_ascii_lowercase())
                .collect(),
        })
        .collect();

    let normalized_weights = quality_weights
        .iter()
        .map(|(k, &v)| (normalize_quality_name(k), v))
        .collect();

    let normalize_langs = |raw: &[String]| -> Vec<String> {
        let mut out: Vec<String> = raw
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out
    };
    let embedded_subtitle_languages = normalize_langs(&input.embedded_subtitle_languages);

    let existing = input.existing.as_ref().map(|ex| WireExisting {
        quality_name: ex.quality_name.to_ascii_lowercase(),
        cf_score: ex.cf_score,
        revision_rank: compute_revision_rank(ex.proper, ex.repack, ex.real),
        release_group: input
            .existing_release_group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        embedded_subtitle_languages: normalize_langs(&ex.embedded_subtitle_languages),
    });

    let mut wanted_seasons = input.wanted_seasons.clone();
    wanted_seasons.sort_unstable();
    wanted_seasons.dedup();

    WireEvalInput {
        dialect: (!use_canonical_quality_name).then_some(input.dialect.as_str()),
        release: WireRelease {
            raw_title: input.release.raw_title.clone(),
            release_group: input.release.release_group.clone(),
            edition: input.release.edition.clone(),
            source: input.effective_source_name(),
            resolution_px: input.effective_resolution_px(),
            quality_modifier: modifier.as_str(),
            release_type: input.release.release_type,
            year: input.release.year,
            size_bytes: input.size_bytes,
            video_codec: input
                .release
                .video_codec
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase()),
            hdr: input
                .release
                .hdr
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .collect(),
            audio_codec: input
                .release
                .audio_codec
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase()),
            audio_channels: input
                .release
                .audio_channels
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase()),
            languages: languages.clone(),
            embedded_subtitle_languages,
            seasons: input.effective_seasons(),
            episodes: input.release.episodes.clone(),
            absolute_episodes: input.release.absolute_episodes.clone(),
            proper: q.proper,
            repack: q.repack,
            real: q.real,
            revision_rank,
            quality_name,
            quality_name_explicit: input.quality_name.is_some(),
        },
        languages,
        original_language,
        indexer_flags,
        wanted_seasons,
        profile: WireProfile {
            name: profile.name.clone(),
            scoring_mode: scoring_mode.as_str(),
            proper_upgrade_policy: proper_upgrade_policy.as_str(),
            multi_season_policy: multi_season_policy.as_str(),
            upgrade_allowed: profile.upgrade_allowed,
            cutoff_name: profile.cutoff_name.as_deref().map(str::to_ascii_lowercase),
            min_format_score: profile.min_format_score,
            cutoff_format_score: profile.cutoff_format_score,
            min_upgrade_format_score: profile.min_upgrade_format_score,
            quality_items,
            format_scores: profile.format_scores.clone(),
            quality_weights: normalized_weights,
        },
        existing,
    }
}

fn compute_revision_rank(proper: bool, repack: bool, real: u8) -> u32 {
    u32::from(real) * 2 + u32::from(proper || repack)
}
