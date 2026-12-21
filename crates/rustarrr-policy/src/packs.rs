use std::collections::BTreeMap;

use serde_json::json;

use crate::types::{
    AppDialect, CfSpecification, CompiledRulePack, CustomFormatSpec, MultiSeasonPolicy,
    NativeQualityProfile, ProperUpgradePolicy, QualityProfile, QualityProfileItem, RulePackSpec,
    ScoringMode,
};

pub const NATIVE_TRASH_REGO: &str = r#"package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

custom_rejections contains "br_disk" if {
    effective_source == "br_disk"
}

custom_rejections contains "low_quality_group" if {
    h.lower_release_group in {"yify", "yts", "rarbg", "evo", "fgt", "stuttershit"}
}

custom_rejections contains "vostfr" if {
    regex.match(`(?i:\b(?:vostfr|subfrench)\b)`, input.release.raw_title)
}

custom_rejections contains "not_original_language" if {
    h.is_original_language_missing
}

rule_scores contains {"rule_name": "Dolby Vision", "score": 1500} if {
    "dolby vision" in input.release.hdr
}

rule_scores contains {"rule_name": "HDR10+", "score": 600} if {
    "hdr10+" in input.release.hdr
}

rule_scores contains {"rule_name": "HDR", "score": 500} if {
    not "hdr10+" in input.release.hdr
    some h_tag in input.release.hdr
    h_tag in {"hdr10", "hdr"}
}

rule_scores contains {"rule_name": "TrueHD Atmos", "score": 500} if {
    input.release.audio_codec == "truehd"
    is_string(input.release.audio_channels)
    contains(input.release.audio_channels, "atmos")
}

rule_scores contains {"rule_name": "DTS-HD MA", "score": 400} if {
    input.release.audio_codec == "dts-hd ma"
}

rule_scores contains {"rule_name": "Remux Tier 01", "score": 1950} if {
    effective_source == "bluray_remux"
    h.lower_release_group in {"framestor", "epsilon", "triton", "cinephiles", "ntb", "flux"}
}

rule_scores contains {"rule_name": "WEB Tier 01", "score": 1700} if {
    effective_source in {"web_dl", "web_rip"}
    h.lower_release_group in {"ntb", "flux", "cmrg", "hone", "byndr"}
}
"#;

pub const NATIVE_SEADEX_ANIME_REGO: &str = r#"package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

source_overrides contains "web_dl" if {
    input.release.source == "unknown"
    h.is_known_web_anime_group
}

custom_rejections contains "japanese_sub_only" if {
    regex.match(`(?i:\bjapanese[ ._-]?subs?\b)`, input.release.raw_title)
}

custom_rejections contains "vostfr" if {
    regex.match(`(?i:\b(?:vostfr|subfrench)\b)`, input.release.raw_title)
}

custom_rejections contains "br_disk" if {
    effective_source == "br_disk"
}

custom_rejections contains "not_original_language" if {
    h.is_original_language_missing
}

rule_scores contains {"rule_name": "SeaDex Best", "score": 2000} if {
    "seadex_best" in input.indexer_flags
}

rule_scores contains {"rule_name": "SeaDex", "score": 1000} if {
    "seadex" in input.indexer_flags
}

rule_scores contains {"rule_name": "Anime BD Tier 01", "score": 1400} if {
    effective_source in {"bluray", "bluray_remux"}
    h.lower_release_group in {"mtbb", "gjm", "reinforce", "beatrice-raws", "ember", "judas"}
}

rule_scores contains {"rule_name": "Simulcast WEB Group", "score": 100} if {
    effective_source == "web_dl"
    h.is_known_web_anime_group
}

rule_scores contains {"rule_name": "Dual Audio", "score": 100} if {
    regex.match(`(?i:\b(?:dual[ ._-]?audio|multi[ ._-]?audio)\b)`, input.release.raw_title)
}

rule_scores contains {"rule_name": "Uncensored", "score": 100} if {
    regex.match(`(?i:\buncensored\b)`, input.release.raw_title)
}

rule_scores contains {"rule_name": "Bilibili", "score": 100} if {
    regex.match(`(?i:\b(?:bili|bilibili)\b)`, input.release.raw_title)
}
"#;

pub const KNOWN_WEB_ANIME_SOURCE_REGO: &str = r#"package rustarrr.rules

import rego.v1
import data.rustarrr.cf_helpers as h

source_overrides contains "web_dl" if {
    input.release.source == "unknown"
    h.is_known_web_anime_group
}
"#;

pub fn native_trash_pack() -> CompiledRulePack {
    CompiledRulePack {
        id: "native_trash".to_owned(),
        name: "Native TRaSH Guides".to_owned(),
        version: "1.0.0".to_owned(),
        rego_source: NATIVE_TRASH_REGO.to_owned(),
        default_scores: BTreeMap::new(),
    }
}

pub fn native_seadex_anime_pack() -> CompiledRulePack {
    CompiledRulePack {
        id: "native_seadex_anime".to_owned(),
        name: "Native SeaDex Anime".to_owned(),
        version: "1.0.0".to_owned(),
        rego_source: NATIVE_SEADEX_ANIME_REGO.to_owned(),
        default_scores: BTreeMap::new(),
    }
}

pub fn known_web_anime_source_pack() -> CompiledRulePack {
    CompiledRulePack {
        id: "known_web_anime_source".to_owned(),
        name: "Known WEB Anime Source Resolver".to_owned(),
        version: "1.0.0".to_owned(),
        rego_source: KNOWN_WEB_ANIME_SOURCE_REGO.to_owned(),
        default_scores: BTreeMap::new(),
    }
}

pub fn native_anime_profile() -> NativeQualityProfile {
    NativeQualityProfile {
        profile: QualityProfile {
            name: "Native Anime 1080p".to_owned(),
            upgrade_allowed: true,
            cutoff_name: Some("Bluray-1080p".to_owned()),
            min_format_score: 0,
            cutoff_format_score: 3_500,
            min_upgrade_format_score: 1,
            items: vec![
                QualityProfileItem::leaf("HDTV-1080p", false),
                QualityProfileItem::leaf("WEBRip-1080p", true),
                QualityProfileItem::leaf("WEBDL-1080p", true),
                QualityProfileItem::leaf("Bluray-1080p", true),
                QualityProfileItem::leaf("Remux-1080p", false),
            ],
            format_scores: BTreeMap::new(),
        },
        scoring_mode: ScoringMode::NativeAttributeWeighted,
        proper_upgrade_policy: Some(ProperUpgradePolicy::SameGroupOrHigherScore),
        multi_season_policy: MultiSeasonPolicy::AllContainedWanted,
        quality_weights: BTreeMap::from([
            ("WEBRip-1080p".to_owned(), 900),
            ("WEBDL-1080p".to_owned(), 1_000),
            ("Bluray-1080p".to_owned(), 1_200),
        ]),
    }
}

pub fn native_media_profile() -> NativeQualityProfile {
    NativeQualityProfile {
        profile: QualityProfile {
            name: "Native 1080p/2160p".to_owned(),
            upgrade_allowed: true,
            cutoff_name: None,
            min_format_score: 0,
            cutoff_format_score: 5_000,
            min_upgrade_format_score: 1,
            items: vec![
                QualityProfileItem::leaf("WEBRip-1080p", true),
                QualityProfileItem::leaf("WEBDL-1080p", true),
                QualityProfileItem::leaf("Bluray-1080p", true),
                QualityProfileItem::leaf("Remux-1080p", true),
                QualityProfileItem::leaf("WEBRip-2160p", true),
                QualityProfileItem::leaf("WEBDL-2160p", true),
                QualityProfileItem::leaf("Bluray-2160p", true),
                QualityProfileItem::leaf("Remux-2160p", true),
            ],
            format_scores: BTreeMap::new(),
        },
        scoring_mode: ScoringMode::NativeAttributeWeighted,
        proper_upgrade_policy: Some(ProperUpgradePolicy::SameGroupOrHigherScore),
        multi_season_policy: MultiSeasonPolicy::AllContainedWanted,
        quality_weights: BTreeMap::from([
            ("WEBRip-1080p".to_owned(), 900),
            ("WEBDL-1080p".to_owned(), 1_000),
            ("Bluray-1080p".to_owned(), 1_200),
            ("Remux-1080p".to_owned(), 1_500),
            ("WEBRip-2160p".to_owned(), 1_400),
            ("WEBDL-2160p".to_owned(), 1_600),
            ("Bluray-2160p".to_owned(), 1_900),
            ("Remux-2160p".to_owned(), 2_200),
        ]),
    }
}

fn spec(
    name: &str,
    implementation: &str,
    negate: bool,
    required: bool,
    fields: impl IntoIterator<Item = (&'static str, serde_json::Value)>,
) -> CfSpecification {
    CfSpecification {
        name: name.to_owned(),
        implementation: implementation.to_owned(),
        negate,
        required,
        fields: fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    }
}

pub fn japanese_sub_only_cf(dialect: AppDialect) -> CustomFormatSpec {
    CustomFormatSpec {
        app: dialect,
        name: "Japanese Sub".to_owned(),
        specifications: vec![spec(
            "Japanese Sub",
            "ReleaseTitleSpecification",
            false,
            true,
            [("value", json!(r"\bJapanese[ ._-]?Subs?\b"))],
        )],
    }
}

pub fn not_original_language_cf(dialect: AppDialect) -> CustomFormatSpec {
    CustomFormatSpec {
        app: dialect,
        name: "Not Original Language".to_owned(),
        specifications: vec![spec(
            "Not Original Language",
            "LanguageSpecification",
            true,
            true,
            [("value", json!(-2)), ("exceptLanguage", json!(false))],
        )],
    }
}

pub fn builtin_trash_pack(dialect: AppDialect) -> RulePackSpec {
    let mut custom_formats = vec![
        CustomFormatSpec {
            app: dialect,
            name: "VOSTFR".to_owned(),
            specifications: vec![spec(
                "VOSTFR",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\b(VOSTFR|SUBFRENCH)\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "LQ".to_owned(),
            specifications: vec![spec(
                "Low Quality Groups",
                "ReleaseGroupSpecification",
                false,
                true,
                [("value", json!(r"^(YIFY|YTS|RARBG|EVO|FGT|STUTTERSHIT)$"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "DV".to_owned(),
            specifications: vec![spec(
                "Dolby Vision",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\b(DV|DoVi|Dolby[ ._-]?Vision)\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "HDR".to_owned(),
            specifications: vec![spec(
                "HDR",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\bHDR(10(\+|Plus)?)?\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "TrueHD ATMOS".to_owned(),
            specifications: vec![
                spec(
                    "TrueHD",
                    "ReleaseTitleSpecification",
                    false,
                    true,
                    [("value", json!(r"\bTrueHD\b"))],
                ),
                spec(
                    "Atmos",
                    "ReleaseTitleSpecification",
                    false,
                    true,
                    [("value", json!(r"\bAtmos\b"))],
                ),
            ],
        },
        CustomFormatSpec {
            app: dialect,
            name: "Remux Tier 01".to_owned(),
            specifications: match dialect {
                AppDialect::Radarr => vec![
                    spec(
                        "Bluray Source",
                        "SourceSpecification",
                        false,
                        true,
                        [("value", json!(9))],
                    ),
                    spec(
                        "Remux Modifier",
                        "QualityModifierSpecification",
                        false,
                        true,
                        [("value", json!(5))],
                    ),
                    spec(
                        "Top Remux Groups",
                        "ReleaseGroupSpecification",
                        false,
                        true,
                        [("value", json!(r"^(FraMeSToR|EPSiLON|TRiToN|CiNEPHiLES)$"))],
                    ),
                ],
                AppDialect::Sonarr => vec![
                    spec(
                        "BlurayRaw Source",
                        "SourceSpecification",
                        false,
                        true,
                        [("value", json!(7))],
                    ),
                    spec(
                        "Top Remux Groups",
                        "ReleaseGroupSpecification",
                        false,
                        true,
                        [("value", json!(r"^(FraMeSToR|EPSiLON|NTb|FLUX)$"))],
                    ),
                ],
            },
        },
        CustomFormatSpec {
            app: dialect,
            name: "WEB Tier 01".to_owned(),
            specifications: {
                let (webdl_id, webrip_id) = match dialect {
                    AppDialect::Radarr => (7, 8),
                    AppDialect::Sonarr => (3, 4),
                };
                vec![
                    spec(
                        "WEB-DL",
                        "SourceSpecification",
                        false,
                        false,
                        [("value", json!(webdl_id))],
                    ),
                    spec(
                        "WEBRip",
                        "SourceSpecification",
                        false,
                        false,
                        [("value", json!(webrip_id))],
                    ),
                    spec(
                        "Top WEB Groups",
                        "ReleaseGroupSpecification",
                        false,
                        true,
                        [("value", json!(r"^(NTb|FLUX|CMRG|HONE|BYNDR)$"))],
                    ),
                ]
            },
        },
        not_original_language_cf(dialect),
    ];

    if dialect == AppDialect::Radarr {
        custom_formats.push(CustomFormatSpec {
            app: dialect,
            name: "BR-DISK".to_owned(),
            specifications: vec![
                spec(
                    "Bluray Source",
                    "SourceSpecification",
                    false,
                    true,
                    [("value", json!(9))],
                ),
                spec(
                    "BR-DISK Modifier",
                    "QualityModifierSpecification",
                    false,
                    true,
                    [("value", json!(4))],
                ),
            ],
        });
    }

    let mut default_scores = BTreeMap::from([
        ("VOSTFR".to_owned(), -10_000),
        ("LQ".to_owned(), -10_000),
        ("DV".to_owned(), 1_500),
        ("HDR".to_owned(), 500),
        ("TrueHD ATMOS".to_owned(), 500),
        ("Remux Tier 01".to_owned(), 1_950),
        ("WEB Tier 01".to_owned(), 1_700),
        ("Not Original Language".to_owned(), -10_000),
    ]);
    if dialect == AppDialect::Radarr {
        default_scores.insert("BR-DISK".to_owned(), -10_000);
    }

    RulePackSpec {
        id: format!("trash_{}", dialect.as_str()),
        name: format!("TRaSH Guides ({})", dialect.as_str()),
        version: "1.0.0".to_owned(),
        dialect,
        custom_formats,
        default_scores,
    }
}

pub fn builtin_seadex_anime_pack() -> RulePackSpec {
    let dialect = AppDialect::Sonarr;
    let custom_formats = vec![
        japanese_sub_only_cf(dialect),
        CustomFormatSpec {
            app: dialect,
            name: "VOSTFR".to_owned(),
            specifications: vec![spec(
                "VOSTFR",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\b(VOSTFR|SUBFRENCH)\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "Bilibili".to_owned(),
            specifications: vec![spec(
                "Bilibili",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\b(BILI|BILIBILI)\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "Dual Audio".to_owned(),
            specifications: vec![spec(
                "Dual Audio",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\b(Dual[ ._-]?Audio|Multi[ ._-]?Audio)\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "Uncensored".to_owned(),
            specifications: vec![spec(
                "Uncensored",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\bUncensored\b"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "SubsPlease".to_owned(),
            specifications: vec![spec(
                "Simulcast Groups",
                "ReleaseGroupSpecification",
                false,
                true,
                [("value", json!(r"^(SubsPlease|Erai-raws|ToonsHub|VARYG)$"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "SeaDex Best".to_owned(),
            specifications: vec![spec(
                "SeaDex Best Flag",
                "IndexerFlagSpecification",
                false,
                true,
                [("value", json!("seadex_best"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "SeaDex".to_owned(),
            specifications: vec![spec(
                "SeaDex Flag",
                "IndexerFlagSpecification",
                false,
                true,
                [("value", json!("seadex"))],
            )],
        },
        CustomFormatSpec {
            app: dialect,
            name: "Anime BD Tier 01".to_owned(),
            specifications: vec![
                spec(
                    "Bluray Source",
                    "SourceSpecification",
                    false,
                    true,
                    [("value", json!(6))],
                ),
                spec(
                    "Anime BD Groups",
                    "ReleaseGroupSpecification",
                    false,
                    true,
                    [(
                        "value",
                        json!(r"^(MTBB|GJM|ReinForce|Beatrice-Raws|EMBER|Judas)$"),
                    )],
                ),
            ],
        },
        not_original_language_cf(dialect),
    ];

    let default_scores = BTreeMap::from([
        ("Japanese Sub".to_owned(), -10_000),
        ("VOSTFR".to_owned(), -10_000),
        ("Bilibili".to_owned(), 100),
        ("Dual Audio".to_owned(), 100),
        ("Uncensored".to_owned(), 100),
        ("SubsPlease".to_owned(), 100),
        ("SeaDex Best".to_owned(), 2_000),
        ("SeaDex".to_owned(), 1_000),
        ("Anime BD Tier 01".to_owned(), 1_400),
        ("Not Original Language".to_owned(), -10_000),
    ]);

    RulePackSpec {
        id: "seadex_anime".to_owned(),
        name: "SeaDex Anime".to_owned(),
        version: "1.0.0".to_owned(),
        dialect,
        custom_formats,
        default_scores,
    }
}

pub fn default_anime_profile() -> QualityProfile {
    let pack = builtin_seadex_anime_pack();
    QualityProfile {
        name: "Anime 1080p".to_owned(),
        upgrade_allowed: true,
        cutoff_name: Some("Bluray-1080p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: 2_000,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("SDTV", false),
            QualityProfileItem::leaf("HDTV-720p", false),
            QualityProfileItem::leaf("HDTV-1080p", true),
            QualityProfileItem::group("WEB 1080p", true, ["WEBRip-1080p", "WEBDL-1080p"]),
            QualityProfileItem::leaf("Bluray-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p Remux", false),
        ],
        format_scores: pack.default_scores,
    }
}
