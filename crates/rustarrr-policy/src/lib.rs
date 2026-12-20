mod compiler;
mod error;
mod lifecycle;
mod packs;
mod scoring;
mod types;

pub use compiler::{
    CF_HELPERS_REGO, compile_custom_formats, compile_rule_pack, resolve_source_value,
};
pub use error::{PolicyError, PolicyResult};
pub use lifecycle::{PLAYS_CACHE_POLICY_REGO, PlaysCachePolicy};
pub use packs::{
    builtin_seadex_anime_pack, builtin_trash_pack, default_anime_profile, japanese_sub_only_cf,
    not_original_language_cf,
};
pub use rustarrr_domain::{ParsedRelease, PolicyDecision, RuleScore};
pub use scoring::{RegoModuleSource, SCORING_POLICY_REGO, ScoringEngine};
pub use types::{
    AppDialect, CfSpecification, CompiledRulePack, CustomFormatSpec, DEFAULT_PLAYS_CACHE_CAP_BYTES,
    EvictionPlan, ExistingRelease, PlayCacheEntry, PlaysCacheInput, QualityModifier,
    QualityProfile, QualityProfileItem, ReleaseEvaluationInput, RulePackSpec,
    canonical_quality_name, resolution_px,
};
