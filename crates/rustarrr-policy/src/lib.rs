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
    KNOWN_WEB_ANIME_SOURCE_REGO, NATIVE_SEADEX_ANIME_REGO, NATIVE_TRASH_REGO,
    builtin_seadex_anime_pack, builtin_trash_pack, default_anime_profile, japanese_sub_only_cf,
    known_web_anime_source_pack, native_anime_profile, native_media_profile,
    native_seadex_anime_pack, native_trash_pack, not_original_language_cf,
};
pub use rustarrr_domain::{ParsedRelease, PolicyDecision, RuleScore};
pub use scoring::{RegoModuleSource, SCORING_POLICY_REGO, ScoringEngine};
pub use types::{
    AppDialect, CfSpecification, CompiledRulePack, CustomFormatSpec, DEFAULT_PLAYS_CACHE_CAP_BYTES,
    EvictionPlan, ExistingRelease, MultiSeasonPolicy, NativeQualityProfile, PlayCacheEntry,
    PlaysCacheInput, ProperUpgradePolicy, QualityModifier, QualityProfile, QualityProfileItem,
    ReleaseEvaluationInput, RulePackSpec, ScoringMode, canonical_native_quality_name,
    canonical_quality_name, canonical_source_name, resolution_px,
};
