use std::collections::BTreeMap;

use regorus::{CompiledPolicy, PolicyModule, Value as RegoValue};
use rustarrr_domain::{PolicyDecision, QualitySource, ReleaseType};
use serde::Serialize;

use crate::compiler::{
    CF_HELPERS_REGO, compile_custom_formats_scoped, compile_rule_pack, normalize_flag_name,
};
use crate::error::{PolicyError, PolicyResult};
use crate::types::{
    CompiledRulePack, CustomFormatSpec, QualityProfile, ReleaseEvaluationInput, RulePackSpec,
    resolution_px,
};

pub const SCORING_POLICY_REGO: &str = r#"package rustarrr.scoring

import rego.v1

_item_matches_quality(item, q_name) if {
    count(item.members) == 0
    item.name == q_name
}

_item_matches_quality(item, q_name) if {
    count(item.members) > 0
    some member in item.members
    member == q_name
}

_item_matches_cutoff(item, c_name) if {
    item.name == c_name
}

_item_matches_cutoff(item, c_name) if {
    some member in item.members
    member == c_name
}

_candidate_ranks := [idx |
    some idx, item in input.profile.quality_items
    _item_matches_quality(item, input.release.quality_name)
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
    some idx, item in input.profile.quality_items
    _item_matches_cutoff(item, input.profile.cutoff_name)
]

cutoff_rank := max(_cutoff_ranks) if {
    count(_cutoff_ranks) > 0
} else := -1

_existing_ranks := [idx |
    input.existing != null
    some idx, item in input.profile.quality_items
    _item_matches_quality(item, input.existing.quality_name)
]

existing_quality_rank := max(_existing_ranks) if {
    count(_existing_ranks) > 0
} else := -1

matched_rules := array.concat(
    [{"rule_name": name, "score": input.profile.format_scores[name]} |
        some name in sort([n | some n in data.rustarrr.cf.cf_matched; _ := input.profile.format_scores[n]])
    ],
    [{"rule_name": pair[0], "score": pair[1]} |
        some pair in sort([[r.rule_name, r.score] | some r in data.rustarrr.rules.rule_scores])
    ],
)

total_score := sum([r.score | some r in matched_rules])

_is_revision_upgrade if {
    input.existing != null
    candidate_quality_rank == existing_quality_rank
    input.release.revision_rank > input.existing.revision_rank
    total_score >= input.existing.cf_score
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
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank < existing_quality_rank
}

_rej_pairs contains [5, "quality_cutoff_already_met"] if {
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank > existing_quality_rank
    cutoff_rank >= 0
    existing_quality_rank >= cutoff_rank
}

_rej_pairs contains [6, "cf_score_cutoff_already_met"] if {
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank == existing_quality_rank
    not _is_revision_upgrade
    input.existing.cf_score >= input.profile.cutoff_format_score
}

_rej_pairs contains [7, "not_an_upgrade_cf_score"] if {
    input.existing != null
    input.profile.upgrade_allowed
    quality_allowed
    candidate_quality_rank == existing_quality_rank
    not _is_revision_upgrade
    input.existing.cf_score < input.profile.cutoff_format_score
    total_score - input.existing.cf_score < input.profile.min_upgrade_format_score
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
    user_modules: Vec<RegoModuleSource>,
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

        Ok(Self {
            compiled,
            user_modules,
        })
    }

    pub fn rego_modules(&self) -> &[RegoModuleSource] {
        &self.user_modules
    }

    pub fn evaluate(
        &self,
        profile: &QualityProfile,
        input: &ReleaseEvaluationInput,
    ) -> PolicyResult<PolicyDecision> {
        let wire = build_wire_input(profile, input);
        let input_json = serde_json::to_string(&wire)?;
        let rego_input = RegoValue::from_json_str(&input_json)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result = self
            .compiled
            .eval_with_input(rego_input)
            .map_err(|err| PolicyError::RegoEval(err.to_string()))?;
        let result_json = result
            .to_json_str()
            .map_err(|err| PolicyError::InvalidResult(err.to_string()))?;
        let decision: PolicyDecision = serde_json::from_str(&result_json)?;
        Ok(decision)
    }
}

#[derive(Serialize)]
struct WireEvalInput {
    dialect: &'static str,
    release: WireRelease,
    languages: Vec<String>,
    original_language: Option<String>,
    indexer_flags: Vec<String>,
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
    release_type: &'static str,
    year: Option<u16>,
    size_bytes: Option<u64>,
    proper: bool,
    repack: bool,
    real: u8,
    revision_rank: u32,
    quality_name: String,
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
    upgrade_allowed: bool,
    cutoff_name: Option<String>,
    min_format_score: i32,
    cutoff_format_score: i32,
    min_upgrade_format_score: i32,
    quality_items: Vec<WireQualityItem>,
    format_scores: BTreeMap<String, i32>,
}

#[derive(Serialize)]
struct WireExisting {
    quality_name: String,
    cf_score: i32,
    revision_rank: u32,
}

fn build_wire_input(profile: &QualityProfile, input: &ReleaseEvaluationInput) -> WireEvalInput {
    let modifier = input.effective_modifier();
    let quality_name = input.effective_quality_name().to_ascii_lowercase();
    let q = &input.release.quality;
    let revision_rank = compute_revision_rank(q.proper, q.repack, q.real);

    let languages = input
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

    let existing = input.existing.as_ref().map(|ex| WireExisting {
        quality_name: ex.quality_name.to_ascii_lowercase(),
        cf_score: ex.cf_score,
        revision_rank: compute_revision_rank(ex.proper, ex.repack, ex.real),
    });

    WireEvalInput {
        dialect: input.dialect.as_str(),
        release: WireRelease {
            raw_title: input.release.raw_title.clone(),
            release_group: input.release.release_group.clone(),
            edition: input.release.edition.clone(),
            source: source_to_str(q.source),
            resolution_px: resolution_px(q.resolution),
            quality_modifier: modifier.as_str(),
            release_type: release_type_to_str(input.release.release_type),
            year: input.release.year,
            size_bytes: input.size_bytes,
            proper: q.proper,
            repack: q.repack,
            real: q.real,
            revision_rank,
            quality_name,
        },
        languages,
        original_language,
        indexer_flags,
        profile: WireProfile {
            name: profile.name.clone(),
            upgrade_allowed: profile.upgrade_allowed,
            cutoff_name: profile.cutoff_name.as_deref().map(str::to_ascii_lowercase),
            min_format_score: profile.min_format_score,
            cutoff_format_score: profile.cutoff_format_score,
            min_upgrade_format_score: profile.min_upgrade_format_score,
            quality_items,
            format_scores: profile.format_scores.clone(),
        },
        existing,
    }
}

fn compute_revision_rank(proper: bool, repack: bool, real: u8) -> u32 {
    u32::from(real) * 2 + u32::from(proper || repack)
}

fn source_to_str(source: QualitySource) -> &'static str {
    match source {
        QualitySource::Unknown => "unknown",
        QualitySource::Cam => "cam",
        QualitySource::Telesync => "telesync",
        QualitySource::Telecine => "telecine",
        QualitySource::Workprint => "workprint",
        QualitySource::Dvd => "dvd",
        QualitySource::Tv => "tv",
        QualitySource::WebDl => "web_dl",
        QualitySource::WebRip => "web_rip",
        QualitySource::Bluray => "bluray",
        QualitySource::BlurayRaw => "bluray_raw",
        QualitySource::BrDisk => "br_disk",
    }
}

fn release_type_to_str(release_type: ReleaseType) -> &'static str {
    match release_type {
        ReleaseType::Unknown => "unknown",
        ReleaseType::Movie => "movie",
        ReleaseType::SingleEpisode => "single_episode",
        ReleaseType::MultiEpisode => "multi_episode",
        ReleaseType::SeasonPack => "season_pack",
    }
}
