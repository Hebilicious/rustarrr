use std::collections::BTreeMap;

use serde_json::json;

use crate::types::{
    AppDialect, CfSpecification, CustomFormatSpec, QualityProfile, QualityProfileItem, RulePackSpec,
};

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
