use std::collections::HashMap;
use std::path::Path;

use rustarrr_domain::{ParsedRelease, Quality, QualitySource, ReleaseType, Resolution, RuleScore};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, ExistingRelease, PlayCacheEntry,
    PlaysCacheInput, PlaysCachePolicy, PolicyError, QualityModifier, QualityProfile,
    QualityProfileItem, RegoModuleSource, ReleaseEvaluationInput, ScoringEngine,
    builtin_seadex_anime_pack, builtin_trash_pack, compile_custom_formats, compile_rule_pack,
    default_anime_profile, japanese_sub_only_cf,
};
use serde::Deserialize;
use serde_json::json;

#[derive(Debug, Deserialize)]
struct FixtureQualityItem {
    name: String,
    allowed: bool,
    #[serde(default)]
    items: Vec<FixtureQualityItem>,
}

#[derive(Debug, Deserialize)]
struct FixtureFormatScore {
    name: String,
    score: i32,
}

#[derive(Debug, Deserialize)]
struct FixtureQualityProfile {
    app: AppDialect,
    name: String,
    upgrade_allowed: bool,
    cutoff_name: Option<String>,
    min_format_score: i32,
    cutoff_format_score: i32,
    items: Vec<FixtureQualityItem>,
    format_scores: Vec<FixtureFormatScore>,
}

#[derive(Debug, Deserialize)]
struct FixtureScoringCase {
    id: String,
    app: AppDialect,
    profile_name: String,
    raw_title: String,
    title_original_language: String,
    parsed_languages: Vec<String>,
    quality_name: Option<String>,
    oracle_matched_custom_formats: Vec<String>,
    expected_cf_score: i32,
    expected_accepted: bool,
    expected_rejections: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct FixtureFile {
    custom_formats: Vec<CustomFormatSpec>,
    quality_profiles: Vec<FixtureQualityProfile>,
    scoring_cases: Vec<FixtureScoringCase>,
}

fn to_profile_item(item: &FixtureQualityItem) -> QualityProfileItem {
    QualityProfileItem {
        name: item.name.clone(),
        allowed: item.allowed,
        items: item.items.iter().map(to_profile_item).collect(),
    }
}

fn to_quality_profile(profile: &FixtureQualityProfile) -> QualityProfile {
    QualityProfile {
        name: profile.name.clone(),
        upgrade_allowed: profile.upgrade_allowed,
        cutoff_name: profile.cutoff_name.clone(),
        min_format_score: profile.min_format_score,
        cutoff_format_score: profile.cutoff_format_score,
        min_upgrade_format_score: 1,
        items: profile.items.iter().map(to_profile_item).collect(),
        format_scores: profile
            .format_scores
            .iter()
            .map(|fs| (fs.name.clone(), fs.score))
            .collect(),
    }
}

fn cf_spec(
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

fn simple_profile(scores: impl IntoIterator<Item = (&'static str, i32)>) -> QualityProfile {
    QualityProfile {
        name: "Test Profile".to_owned(),
        upgrade_allowed: true,
        cutoff_name: Some("Bluray-1080p".to_owned()),
        min_format_score: 0,
        cutoff_format_score: 1000,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("SDTV", false),
            QualityProfileItem::leaf("HDTV-720p", true),
            QualityProfileItem::leaf("HDTV-1080p", true),
            QualityProfileItem::group("WEB 1080p", true, ["WEBRip-1080p", "WEBDL-1080p"]),
            QualityProfileItem::leaf("Bluray-1080p", true),
            QualityProfileItem::leaf("Remux-1080p", true),
            QualityProfileItem::leaf("Bluray-1080p Remux", true),
            QualityProfileItem::leaf("Remux-2160p", true),
            QualityProfileItem::leaf("BR-DISK", true),
        ],
        format_scores: scores
            .into_iter()
            .map(|(name, score)| (name.to_owned(), score))
            .collect(),
    }
}

#[test]
fn oracle_policy_fixtures_achieve_100_percent_parity() {
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rustarrr-oracle/fixtures/policy_scoring_fixtures.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", fixture_path.display()));
    let fixtures: FixtureFile = serde_json::from_str(&raw).expect("deserialize policy fixtures");

    assert!(!fixtures.scoring_cases.is_empty());

    let combined_engine =
        ScoringEngine::from_custom_formats(&fixtures.custom_formats).expect("compile all CFs");
    let radarr_cfs: Vec<CustomFormatSpec> = fixtures
        .custom_formats
        .iter()
        .filter(|cf| cf.app == AppDialect::Radarr)
        .cloned()
        .collect();
    let sonarr_cfs: Vec<CustomFormatSpec> = fixtures
        .custom_formats
        .iter()
        .filter(|cf| cf.app == AppDialect::Sonarr)
        .cloned()
        .collect();
    let radarr_engine = ScoringEngine::from_custom_formats(&radarr_cfs).expect("compile radarr");
    let sonarr_engine = ScoringEngine::from_custom_formats(&sonarr_cfs).expect("compile sonarr");

    let profiles: HashMap<(AppDialect, &str), QualityProfile> = fixtures
        .quality_profiles
        .iter()
        .map(|p| ((p.app, p.name.as_str()), to_quality_profile(p)))
        .collect();

    let mut matched_cases = 0usize;
    for case in &fixtures.scoring_cases {
        let profile = profiles
            .get(&(case.app, case.profile_name.as_str()))
            .unwrap_or_else(|| panic!("missing profile {} for {:?}", case.profile_name, case.app));

        // Live Radarr/Sonarr `/api/v3/parse?title=...` runs without a matched library entity,
        // so `Language.Original` (-2) has no bound title original language during oracle capture.
        let mut release = ParsedRelease {
            raw_title: case.raw_title.clone(),
            languages: case.parsed_languages.clone(),
            ..ParsedRelease::default()
        };
        release.release_type = match case.app {
            AppDialect::Radarr => ReleaseType::Movie,
            AppDialect::Sonarr => ReleaseType::SingleEpisode,
        };

        let mut eval_input = ReleaseEvaluationInput::new(case.app, release);
        eval_input.quality_name = case.quality_name.clone();

        let decision = combined_engine
            .evaluate(profile, &eval_input)
            .unwrap_or_else(|err| panic!("eval failed for {}: {err}", case.id));
        let app_engine = match case.app {
            AppDialect::Radarr => &radarr_engine,
            AppDialect::Sonarr => &sonarr_engine,
        };
        let app_decision = app_engine
            .evaluate(profile, &eval_input)
            .unwrap_or_else(|err| panic!("per-app eval failed for {}: {err}", case.id));
        assert_eq!(
            decision, app_decision,
            "combined engine diverged from per-app engine on {}",
            case.id
        );

        let mut matched_names: Vec<String> = decision
            .matched_rules
            .iter()
            .map(|r| r.rule_name.clone())
            .collect();
        matched_names.sort();

        assert_eq!(
            matched_names, case.oracle_matched_custom_formats,
            "CF match mismatch on {} ({})",
            case.id, case.raw_title
        );
        assert_eq!(
            decision.total_score, case.expected_cf_score,
            "CF score mismatch on {}",
            case.id
        );
        assert_eq!(
            decision.accepted, case.expected_accepted,
            "accepted mismatch on {}",
            case.id
        );
        assert_eq!(
            decision.rejections, case.expected_rejections,
            "rejections mismatch on {}",
            case.id
        );
        let summed: i32 = decision.matched_rules.iter().map(|r| r.score).sum();
        assert_eq!(summed, decision.total_score);

        if case
            .parsed_languages
            .iter()
            .any(|l| l.eq_ignore_ascii_case(&case.title_original_language))
        {
            let mut bound_input = eval_input.clone();
            bound_input.original_language = Some(case.title_original_language.clone());
            let bound = combined_engine
                .evaluate(profile, &bound_input)
                .expect("bound eval");
            let bound_names: Vec<&str> = bound
                .matched_rules
                .iter()
                .map(|r| r.rule_name.as_str())
                .collect();
            assert!(
                !bound_names.contains(&"radarr-cf-02") && !bound_names.contains(&"sonarr-cf-04"),
                "expected bound original language {} to satisfy -2 on {}",
                case.title_original_language,
                case.id
            );
        }

        matched_cases += 1;
    }

    assert_eq!(matched_cases, fixtures.scoring_cases.len());
}

#[test]
fn app_dialect_quality_source_indices_diverge_between_radarr_and_sonarr() {
    let cfs = vec![
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "radarr-src-7".to_owned(),
            specifications: vec![cf_spec(
                "src7",
                "SourceSpecification",
                false,
                true,
                [("value", json!(7))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "sonarr-src-7".to_owned(),
            specifications: vec![cf_spec(
                "src7",
                "SourceSpecification",
                false,
                true,
                [("value", json!(7))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "radarr-src-6".to_owned(),
            specifications: vec![cf_spec(
                "src6",
                "SourceSpecification",
                false,
                true,
                [("value", json!(6))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "sonarr-src-6".to_owned(),
            specifications: vec![cf_spec(
                "src6",
                "SourceSpecification",
                false,
                true,
                [("value", json!(6))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "radarr-bluray-9".to_owned(),
            specifications: vec![cf_spec(
                "src9",
                "SourceSpecification",
                false,
                true,
                [("value", json!(9))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "sonarr-str-webdl".to_owned(),
            specifications: vec![cf_spec(
                "str",
                "SourceSpecification",
                false,
                true,
                [("value", json!("webdl"))],
            )],
        },
    ];

    let engine = ScoringEngine::from_custom_formats(&cfs).expect("compile dialect CFs");
    let profile = simple_profile([
        ("radarr-src-7", 10),
        ("sonarr-src-7", 20),
        ("radarr-src-6", 30),
        ("sonarr-src-6", 40),
        ("radarr-bluray-9", 50),
        ("sonarr-str-webdl", 60),
    ]);

    let webdl = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let dec = engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, webdl),
        )
        .expect("eval webdl");
    assert_eq!(
        dec.matched_rules,
        vec![
            RuleScore {
                rule_name: "radarr-src-7".to_owned(),
                score: 10,
            },
            RuleScore {
                rule_name: "sonarr-str-webdl".to_owned(),
                score: 60,
            },
        ]
    );

    let remux = ParsedRelease {
        raw_title: "Movie.2024.1080p.BluRay.Remux-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::BlurayRaw,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let dec_remux = engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Sonarr, remux),
        )
        .expect("eval remux");
    assert_eq!(
        dec_remux.matched_rules,
        vec![
            RuleScore {
                rule_name: "radarr-bluray-9".to_owned(),
                score: 50,
            },
            RuleScore {
                rule_name: "sonarr-src-7".to_owned(),
                score: 20,
            },
        ]
    );

    let tv = ParsedRelease {
        raw_title: "Show.S01E01.1080p.HDTV-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::Tv,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let dec_tv = engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, tv),
        )
        .expect("eval tv");
    assert_eq!(
        dec_tv.matched_rules,
        vec![RuleScore {
            rule_name: "radarr-src-6".to_owned(),
            score: 30,
        }]
    );

    let bluray = ParsedRelease {
        raw_title: "Movie.2024.1080p.BluRay-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let dec_bd = engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Sonarr, bluray),
        )
        .expect("eval bluray");
    assert_eq!(
        dec_bd.matched_rules,
        vec![
            RuleScore {
                rule_name: "radarr-bluray-9".to_owned(),
                score: 50,
            },
            RuleScore {
                rule_name: "sonarr-src-6".to_owned(),
                score: 40,
            },
        ]
    );
}

#[test]
fn all_ten_cf_specifications_evaluate_faithfully_through_regorus() {
    let cfs = vec![
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-title".to_owned(),
            specifications: vec![cf_spec(
                "title",
                "ReleaseTitleSpecification",
                false,
                true,
                [("value", json!(r"\bIMAX\b"))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-group".to_owned(),
            specifications: vec![cf_spec(
                "group",
                "ReleaseGroupSpecification",
                false,
                true,
                [("value", json!(r"^framestor$"))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-edition".to_owned(),
            specifications: vec![cf_spec(
                "edition",
                "EditionSpecification",
                false,
                true,
                [("value", json!(r"director'?s\s+cut"))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-resolution".to_owned(),
            specifications: vec![cf_spec(
                "res",
                "ResolutionSpecification",
                false,
                true,
                [("value", json!(2160))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-modifier-remux".to_owned(),
            specifications: vec![cf_spec(
                "mod",
                "QualityModifierSpecification",
                false,
                true,
                [("value", json!(5))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "cf-season-pack".to_owned(),
            specifications: vec![cf_spec(
                "rt",
                "ReleaseTypeSpecification",
                false,
                true,
                [("value", json!(3))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-flag-freeleech-internal".to_owned(),
            specifications: vec![cf_spec(
                "flag",
                "IndexerFlagSpecification",
                false,
                true,
                [("value", json!(33))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-size-range".to_owned(),
            specifications: vec![cf_spec(
                "size",
                "SizeSpecification",
                false,
                true,
                [("min", json!(10.0)), ("max", json!(80.0))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-lang-multi".to_owned(),
            specifications: vec![cf_spec(
                "multi",
                "LanguageSpecification",
                false,
                true,
                [("value", json!("multi")), ("exceptLanguage", json!(false))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-lang-orig-only".to_owned(),
            specifications: vec![cf_spec(
                "orig-only",
                "LanguageSpecification",
                true,
                true,
                [("value", json!(-2)), ("exceptLanguage", json!(true))],
            )],
        },
        CustomFormatSpec {
            app: AppDialect::Radarr,
            name: "cf-lang-japanese".to_owned(),
            specifications: vec![cf_spec(
                "jpn",
                "LanguageSpecification",
                false,
                true,
                [("value", json!(8)), ("exceptLanguage", json!(false))],
            )],
        },
    ];

    let engine = ScoringEngine::from_custom_formats(&cfs).expect("compile all 10 spec kinds");
    let profile = simple_profile([
        ("cf-title", 1),
        ("cf-group", 2),
        ("cf-edition", 4),
        ("cf-resolution", 8),
        ("cf-modifier-remux", 16),
        ("cf-season-pack", 32),
        ("cf-flag-freeleech-internal", 64),
        ("cf-size-range", 128),
        ("cf-lang-multi", 256),
        ("cf-lang-orig-only", 512),
        ("cf-lang-japanese", 1024),
    ]);

    let release = ParsedRelease {
        raw_title: "Film.2024.IMAX.Directors.Cut.2160p.UHD.BluRay.Remux-FraMeSToR".to_owned(),
        release_group: Some("FraMeSToR".to_owned()),
        edition: Some("Director's Cut".to_owned()),
        release_type: ReleaseType::SeasonPack,
        quality: Quality {
            source: QualitySource::BlurayRaw,
            resolution: Resolution::Uhd2160,
            ..Quality::default()
        },
        languages: vec!["Japanese".to_owned(), "English".to_owned()],
        ..ParsedRelease::default()
    };

    let mut input = ReleaseEvaluationInput::new(AppDialect::Radarr, release);
    input.size_bytes = Some(45 * 1024 * 1024 * 1024);
    input.indexer_flags = vec!["G_Freeleech".to_owned(), "Internal".to_owned()];
    input.original_language = Some("Japanese".to_owned());

    let decision = engine
        .evaluate(&profile, &input)
        .expect("evaluate all specs");
    assert!(decision.accepted);
    assert_eq!(
        decision.total_score,
        1 + 2 + 4 + 8 + 16 + 32 + 64 + 128 + 256 + 1024
    );

    let mut orig_only_input = input.clone();
    orig_only_input.release.languages = vec!["Japanese".to_owned()];
    orig_only_input.size_bytes = None;
    let dec2 = engine
        .evaluate(&profile, &orig_only_input)
        .expect("evaluate orig only");
    let names2: Vec<&str> = dec2
        .matched_rules
        .iter()
        .map(|r| r.rule_name.as_str())
        .collect();
    assert!(names2.contains(&"cf-lang-orig-only"));
    assert!(!names2.contains(&"cf-lang-multi"));
    assert!(!names2.contains(&"cf-size-range"));
}

#[test]
fn builtin_trash_seadex_and_japanese_sub_packs_score_and_reject_properly() {
    let seadex_pack = builtin_seadex_anime_pack();
    let trash_pack = builtin_trash_pack(AppDialect::Radarr);
    let anime_profile = default_anime_profile();

    let engine = ScoringEngine::from_rule_packs(&[seadex_pack]).expect("compile seadex pack");

    let jpn_sub = ParsedRelease {
        raw_title: "[SubsPlease] Some Anime - 01 (1080p) Japanese Sub [ABCDEF01].mkv".to_owned(),
        release_group: Some("SubsPlease".to_owned()),
        quality: Quality {
            source: QualitySource::Tv,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let mut jpn_input = ReleaseEvaluationInput::new(AppDialect::Sonarr, jpn_sub);
    jpn_input.original_language = Some("Japanese".to_owned());

    let jpn_dec = engine
        .evaluate(&anime_profile, &jpn_input)
        .expect("eval jpn sub");
    assert!(!jpn_dec.accepted);
    assert_eq!(jpn_dec.total_score, -9900);
    assert!(jpn_dec.matched_rules.contains(&RuleScore {
        rule_name: "Japanese Sub".to_owned(),
        score: -10_000,
    }));
    assert_eq!(jpn_dec.rejections, vec!["below_min_format_score"]);

    let seadex_release = ParsedRelease {
        raw_title: "[MTBB] Some Anime - 01 (BD 1080p Dual Audio).mkv".to_owned(),
        release_group: Some("MTBB".to_owned()),
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        languages: vec!["Japanese".to_owned(), "English".to_owned()],
        ..ParsedRelease::default()
    };
    let mut seadex_input = ReleaseEvaluationInput::new(AppDialect::Sonarr, seadex_release);
    seadex_input.original_language = Some("Japanese".to_owned());
    seadex_input.indexer_flags = vec!["seadex_best".to_owned()];
    seadex_input.existing = Some(ExistingRelease {
        quality_name: "Bluray-1080p".to_owned(),
        cf_score: 1_500,
        proper: false,
        repack: false,
        real: 0,
        embedded_subtitle_languages: Vec::new(),
    });

    let seadex_dec = engine
        .evaluate(&anime_profile, &seadex_input)
        .expect("eval seadex");
    assert!(seadex_dec.accepted);
    assert_eq!(seadex_dec.total_score, 2_000 + 1_400 + 100);

    let compiled_trash = compile_rule_pack(&trash_pack).expect("compile trash pack");
    let trash_engine = ScoringEngine::from_compiled_packs(&[compiled_trash]).expect("load trash");
    let mut trash_profile = simple_profile([]);
    trash_profile.format_scores = trash_pack.default_scores.clone();

    let remux = ParsedRelease {
        raw_title: "Film.2024.2160p.UHD.BluRay.Remux.DV.HDR10.TrueHD.7.1.Atmos-FraMeSToR"
            .to_owned(),
        release_group: Some("FraMeSToR".to_owned()),
        quality: Quality {
            source: QualitySource::BlurayRaw,
            resolution: Resolution::Uhd2160,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let mut remux_input = ReleaseEvaluationInput::new(AppDialect::Radarr, remux);
    remux_input.original_language = Some("English".to_owned());
    remux_input.assume_original_language_if_unknown = true;

    let remux_dec = trash_engine
        .evaluate(&trash_profile, &remux_input)
        .expect("eval trash remux");
    assert!(remux_dec.accepted);
    assert_eq!(remux_dec.total_score, 1_500 + 500 + 500 + 1_950);

    assert_eq!(
        japanese_sub_only_cf(AppDialect::Sonarr).name,
        "Japanese Sub"
    );
}

#[test]
fn custom_rego_rules_and_multiple_packs_compose_without_collisions() {
    let pack_a = compile_rule_pack(&builtin_seadex_anime_pack()).expect("compile seadex");
    let custom_cf = compile_custom_formats(&[CustomFormatSpec {
        app: AppDialect::Sonarr,
        name: "Custom Bonus".to_owned(),
        specifications: vec![cf_spec(
            "bonus",
            "ReleaseTitleSpecification",
            false,
            true,
            [("value", json!(r"\bFLAC\b"))],
        )],
    }])
    .expect("compile custom cf");
    let extra_rego = r#"package rustarrr.rules
import rego.v1

rule_scores contains {"rule_name": "Extra Rego Boost", "score": 250} if {
    contains(lower(input.release.raw_title), "10bit")
}

custom_rejections contains "blocked_cam_tag" if {
    contains(lower(input.release.raw_title), "hdcam")
}
"#
    .to_owned();

    let engine = ScoringEngine::from_rego_modules(vec![
        RegoModuleSource {
            id: "seadex.rego".to_owned(),
            content: pack_a.rego_source,
        },
        RegoModuleSource {
            id: "custom_cf.rego".to_owned(),
            content: custom_cf,
        },
        RegoModuleSource {
            id: "extra_rules.rego".to_owned(),
            content: extra_rego,
        },
    ])
    .expect("compose multiple rego packs");

    let mut profile = default_anime_profile();
    profile.format_scores.insert("Custom Bonus".to_owned(), 75);

    let release = ParsedRelease {
        raw_title: "[MTBB] Anime - 01 (BD 1080p 10bit FLAC).mkv".to_owned(),
        release_group: Some("MTBB".to_owned()),
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let mut input = ReleaseEvaluationInput::new(AppDialect::Sonarr, release);
    input.original_language = Some("Japanese".to_owned());

    let decision = engine.evaluate(&profile, &input).expect("eval composed");
    assert!(decision.accepted);
    assert_eq!(decision.total_score, 1_400 + 75 + 250);
    assert!(decision.matched_rules.contains(&RuleScore {
        rule_name: "Extra Rego Boost".to_owned(),
        score: 250,
    }));

    let mut blocked = input.clone();
    blocked.release.raw_title = "[MTBB] Anime - 01 HDCAM 10bit.mkv".to_owned();
    let blocked_dec = engine.evaluate(&profile, &blocked).expect("eval blocked");
    assert!(!blocked_dec.accepted);
    assert!(
        blocked_dec
            .rejections
            .contains(&"blocked_cam_tag".to_owned())
    );

    let empty_engine = ScoringEngine::from_rego_modules(vec![]).expect("empty engine");
    let empty_dec = empty_engine
        .evaluate(&profile, &input)
        .expect("eval empty engine");
    assert!(empty_dec.accepted);
    assert_eq!(empty_dec.total_score, 0);
    assert!(empty_dec.matched_rules.is_empty());

    let nested_cf = CustomFormatSpec {
        app: AppDialect::Radarr,
        name: "nested-negated-flags".to_owned(),
        specifications: vec![
            cf_spec(
                "not-both-fl-internal",
                "IndexerFlagSpecification",
                true,
                false,
                [("value", json!(33))],
            ),
            cf_spec(
                "scene-flag",
                "IndexerFlagSpecification",
                false,
                false,
                [("value", json!(128))],
            ),
        ],
    };
    let nested_engine =
        ScoringEngine::from_custom_formats(&[nested_cf]).expect("compile nested cf");
    let nested_profile = simple_profile([("nested-negated-flags", 50)]);
    let mut nested_input = ReleaseEvaluationInput::new(
        AppDialect::Radarr,
        ParsedRelease {
            raw_title: "Film.2024.1080p.BluRay-GRP".to_owned(),
            quality: Quality {
                source: QualitySource::Bluray,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            ..ParsedRelease::default()
        },
    );
    nested_input.indexer_flags = vec!["freeleech".to_owned(), "internal".to_owned()];
    assert_eq!(
        nested_engine
            .evaluate(&nested_profile, &nested_input)
            .expect("both flags set -> neither OR branch matches")
            .total_score,
        0
    );
    nested_input.indexer_flags = vec!["freeleech".to_owned()];
    assert_eq!(
        nested_engine
            .evaluate(&nested_profile, &nested_input)
            .expect("missing internal -> negated bitmask matches")
            .total_score,
        50
    );
}

#[test]
fn compiler_rejects_invalid_regex_duplicate_cf_and_unknown_dialect_source() {
    let bad_regex = CustomFormatSpec {
        app: AppDialect::Radarr,
        name: "bad-regex".to_owned(),
        specifications: vec![cf_spec(
            "s1",
            "ReleaseTitleSpecification",
            false,
            true,
            [("value", json!("[unclosed"))],
        )],
    };
    assert!(matches!(
        compile_custom_formats(&[bad_regex]),
        Err(PolicyError::InvalidRegex { .. })
    ));

    let dup = CustomFormatSpec {
        app: AppDialect::Radarr,
        name: "dup".to_owned(),
        specifications: vec![],
    };
    assert!(matches!(
        compile_custom_formats(&[dup.clone(), dup]),
        Err(PolicyError::DuplicateCustomFormat { .. })
    ));

    let bad_src = CustomFormatSpec {
        app: AppDialect::Sonarr,
        name: "bad-src".to_owned(),
        specifications: vec![cf_spec(
            "s1",
            "SourceSpecification",
            false,
            true,
            [("value", json!(9))],
        )],
    };
    assert!(matches!(
        compile_custom_formats(&[bad_src]),
        Err(PolicyError::UnknownSourceValue { .. })
    ));
}

#[test]
fn plays_cache_eviction_respects_default_20gib_cap_and_protections() {
    let policy = PlaysCachePolicy::new().expect("compile lifecycle policy");
    let gib = 1024 * 1024 * 1024u64;

    let plan = policy
        .plan_evictions(&PlaysCacheInput::with_default_cap(vec![
            PlayCacheEntry {
                id: "kept-oldest".to_owned(),
                size_bytes: 8 * gib,
                last_watched_at: 100,
                is_last_watched: false,
                kept: true,
                actively_playing: false,
            },
            PlayCacheEntry {
                id: "evict-first".to_owned(),
                size_bytes: 6 * gib,
                last_watched_at: 200,
                is_last_watched: false,
                kept: false,
                actively_playing: false,
            },
            PlayCacheEntry {
                id: "active-stream".to_owned(),
                size_bytes: 5 * gib,
                last_watched_at: 250,
                is_last_watched: false,
                kept: false,
                actively_playing: true,
            },
            PlayCacheEntry {
                id: "evict-second".to_owned(),
                size_bytes: 5 * gib,
                last_watched_at: 300,
                is_last_watched: false,
                kept: false,
                actively_playing: false,
            },
            PlayCacheEntry {
                id: "stay-newer".to_owned(),
                size_bytes: 3 * gib,
                last_watched_at: 400,
                is_last_watched: false,
                kept: false,
                actively_playing: false,
            },
            PlayCacheEntry {
                id: "last-watched".to_owned(),
                size_bytes: 4 * gib,
                last_watched_at: 500,
                is_last_watched: true,
                kept: false,
                actively_playing: false,
            },
        ]))
        .expect("plan evictions");

    assert_eq!(plan.total_bytes_before, 31 * gib);
    assert_eq!(plan.evict_ids, vec!["evict-first", "evict-second"]);
    assert_eq!(plan.freed_bytes, 11 * gib);
    assert_eq!(plan.projected_bytes_after, 20 * gib);
    assert!(!plan.over_cap_after_eviction);

    assert_eq!(
        QualityModifier::infer_from_source(QualitySource::BlurayRaw),
        QualityModifier::Remux
    );
    assert_eq!(
        QualityModifier::infer_from_source(QualitySource::BrDisk),
        QualityModifier::BrDisk
    );
}

#[test]
fn duplicate_play_cache_ids_are_rejected_without_evicting_protected_entries() {
    let policy = PlaysCachePolicy::new().expect("compile lifecycle policy");
    let gib = 1024 * 1024 * 1024u64;

    let err = policy
        .plan_evictions(&PlaysCacheInput::with_default_cap(vec![
            PlayCacheEntry {
                id: "dup-play".to_owned(),
                size_bytes: 15 * gib,
                last_watched_at: 100,
                is_last_watched: false,
                kept: true,
                actively_playing: false,
            },
            PlayCacheEntry {
                id: "dup-play".to_owned(),
                size_bytes: 15 * gib,
                last_watched_at: 50,
                is_last_watched: false,
                kept: false,
                actively_playing: false,
            },
        ]))
        .expect_err("duplicate play IDs must be rejected");

    assert!(
        matches!(err, PolicyError::InvalidInput(ref msg) if msg.contains("dup-play")),
        "expected InvalidInput naming dup-play, got {err:?}"
    );
}

#[derive(Debug, Deserialize)]
struct SchemaSelectOption {
    value: i64,
    name: String,
}

#[derive(Debug, Deserialize)]
struct SchemaField {
    name: String,
    #[serde(rename = "selectOptions")]
    select_options: Option<Vec<SchemaSelectOption>>,
}

#[derive(Debug, Deserialize)]
struct SchemaSpecEntry {
    implementation: String,
    fields: Vec<SchemaField>,
}

#[derive(Debug, Deserialize)]
struct SchemaDialectOracle {
    radarr: Vec<SchemaSpecEntry>,
    sonarr: Vec<SchemaSpecEntry>,
}

#[test]
fn live_radarr_and_sonarr_schema_select_options_compile_and_match_identically() {
    let oracle_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/schema_dialect_oracle.json");
    let raw = std::fs::read_to_string(&oracle_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", oracle_path.display()));
    let oracle: SchemaDialectOracle =
        serde_json::from_str(&raw).expect("deserialize schema dialect oracle");

    for (dialect, specs) in [
        (AppDialect::Radarr, &oracle.radarr),
        (AppDialect::Sonarr, &oracle.sonarr),
    ] {
        assert!(!specs.is_empty());
        for spec_entry in specs {
            for field in &spec_entry.fields {
                let Some(options) = &field.select_options else {
                    continue;
                };
                assert!(!options.is_empty());
                for opt in options {
                    let cf_by_id = CustomFormatSpec {
                        app: dialect,
                        name: "schema-check".to_owned(),
                        specifications: vec![CfSpecification {
                            name: "opt".to_owned(),
                            implementation: spec_entry.implementation.clone(),
                            negate: false,
                            required: true,
                            fields: [(field.name.clone(), json!(opt.value))]
                                .into_iter()
                                .collect(),
                        }],
                    };
                    let cf_by_name = CustomFormatSpec {
                        app: dialect,
                        name: "schema-check".to_owned(),
                        specifications: vec![CfSpecification {
                            name: "opt".to_owned(),
                            implementation: spec_entry.implementation.clone(),
                            negate: false,
                            required: true,
                            fields: [(field.name.clone(), json!(opt.name))]
                                .into_iter()
                                .collect(),
                        }],
                    };
                    let rego_by_id = compile_custom_formats(&[cf_by_id]).unwrap_or_else(|err| {
                        panic!(
                            "{dialect:?} {} id={} ({}) failed to compile: {err}",
                            spec_entry.implementation, opt.value, opt.name
                        )
                    });
                    let rego_by_name =
                        compile_custom_formats(&[cf_by_name]).unwrap_or_else(|err| {
                            panic!(
                                "{dialect:?} {} name={} (id={}) failed to compile: {err}",
                                spec_entry.implementation, opt.name, opt.value
                            )
                        });
                    assert_eq!(
                        rego_by_id, rego_by_name,
                        "{dialect:?} {} mismatch between numeric {} and name {:?}",
                        spec_entry.implementation, opt.value, opt.name
                    );
                }
            }
        }
    }

    let lookup_option_value = |specs: &[SchemaSpecEntry], impl_name: &str, opt_name: &str| -> i64 {
        specs
            .iter()
            .find(|s| s.implementation == impl_name)
            .and_then(|s| s.fields.iter().find_map(|f| f.select_options.as_ref()))
            .and_then(|opts| opts.iter().find(|o| o.name == opt_name))
            .map(|o| o.value)
            .unwrap_or_else(|| panic!("missing {impl_name} option {opt_name} in live schema"))
    };

    for (opt_name, expected_px) in [("R360p", 360u32), ("R540p", 540u32)] {
        let id = lookup_option_value(&oracle.sonarr, "ResolutionSpecification", opt_name);
        let cf = CustomFormatSpec {
            app: AppDialect::Sonarr,
            name: "res-check".to_owned(),
            specifications: vec![cf_spec(
                opt_name,
                "ResolutionSpecification",
                false,
                true,
                [("value", json!(id))],
            )],
        };
        let engine = ScoringEngine::from_custom_formats(&[cf]).unwrap();
        let profile = simple_profile([("res-check", 100)]);
        let mut matching = ReleaseEvaluationInput::new(
            AppDialect::Sonarr,
            ParsedRelease {
                raw_title: "Show.S01E01".to_owned(),
                quality: Quality {
                    source: QualitySource::WebDl,
                    resolution: Resolution::Unknown,
                    ..Quality::default()
                },
                ..ParsedRelease::default()
            },
        );
        matching.resolution_px_override = Some(expected_px);
        let hit = engine.evaluate(&profile, &matching).unwrap();
        assert_eq!(hit.total_score, 100, "{opt_name} positive match");

        let non_matching = ReleaseEvaluationInput::new(
            AppDialect::Sonarr,
            ParsedRelease {
                raw_title: "Show.S01E01.1080p".to_owned(),
                quality: Quality {
                    source: QualitySource::WebDl,
                    resolution: Resolution::Fhd1080,
                    ..Quality::default()
                },
                ..ParsedRelease::default()
            },
        );
        let miss = engine.evaluate(&profile, &non_matching).unwrap();
        assert_eq!(miss.total_score, 0, "{opt_name} negative mismatch");
    }

    let radarr_thai_id = lookup_option_value(&oracle.radarr, "LanguageSpecification", "Thai");
    let sonarr_thai_id = lookup_option_value(&oracle.sonarr, "LanguageSpecification", "Thai");
    assert_ne!(radarr_thai_id, sonarr_thai_id);
    for (dialect, id, pos_lang, neg_lang) in [
        (AppDialect::Radarr, radarr_thai_id, "Thai", "Bulgarian"),
        (AppDialect::Sonarr, radarr_thai_id, "Bulgarian", "Thai"),
        (AppDialect::Sonarr, sonarr_thai_id, "Thai", "Ukrainian"),
        (AppDialect::Radarr, sonarr_thai_id, "Ukrainian", "Thai"),
    ] {
        let cf = CustomFormatSpec {
            app: dialect,
            name: "lang-id-check".to_owned(),
            specifications: vec![cf_spec(
                "lang",
                "LanguageSpecification",
                false,
                true,
                [("value", json!(id))],
            )],
        };
        let engine = ScoringEngine::from_custom_formats(&[cf]).unwrap();
        let profile = simple_profile([("lang-id-check", 75)]);

        let pos = ParsedRelease {
            raw_title: "Release.1080p".to_owned(),
            quality: Quality {
                source: QualitySource::WebDl,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            languages: vec![pos_lang.to_owned()],
            ..ParsedRelease::default()
        };
        assert_eq!(
            engine
                .evaluate(&profile, &ReleaseEvaluationInput::new(dialect, pos))
                .unwrap()
                .total_score,
            75,
            "{dialect:?} language id={id} should match {pos_lang}"
        );

        let neg = ParsedRelease {
            raw_title: "Release.1080p".to_owned(),
            quality: Quality {
                source: QualitySource::WebDl,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            languages: vec![neg_lang.to_owned()],
            ..ParsedRelease::default()
        };
        assert_eq!(
            engine
                .evaluate(&profile, &ReleaseEvaluationInput::new(dialect, neg))
                .unwrap()
                .total_score,
            0,
            "{dialect:?} language id={id} must not match {neg_lang}"
        );
    }

    let radarr_scene_flag =
        lookup_option_value(&oracle.radarr, "IndexerFlagSpecification", "G Scene");
    let sonarr_nuked_flag =
        lookup_option_value(&oracle.sonarr, "IndexerFlagSpecification", "Nuked");
    assert_eq!(radarr_scene_flag, sonarr_nuked_flag);
    for (dialect, flag_id, pos_flag, neg_flag) in [
        (AppDialect::Radarr, radarr_scene_flag, "G Scene", "Nuked"),
        (AppDialect::Sonarr, sonarr_nuked_flag, "Nuked", "Scene"),
    ] {
        let cf = CustomFormatSpec {
            app: dialect,
            name: "flag-id-check".to_owned(),
            specifications: vec![cf_spec(
                "flag",
                "IndexerFlagSpecification",
                false,
                true,
                [("value", json!(flag_id))],
            )],
        };
        let engine = ScoringEngine::from_custom_formats(&[cf]).unwrap();
        let profile = simple_profile([("flag-id-check", 50)]);

        let base_release = ParsedRelease {
            raw_title: "Release.1080p".to_owned(),
            quality: Quality {
                source: QualitySource::WebDl,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            ..ParsedRelease::default()
        };
        let mut pos_in = ReleaseEvaluationInput::new(dialect, base_release.clone());
        pos_in.indexer_flags = vec![pos_flag.to_owned()];
        assert_eq!(engine.evaluate(&profile, &pos_in).unwrap().total_score, 50);

        let mut neg_in = ReleaseEvaluationInput::new(dialect, base_release);
        neg_in.indexer_flags = vec![neg_flag.to_owned()];
        assert_eq!(engine.evaluate(&profile, &neg_in).unwrap().total_score, 0);
    }

    let year_cf = CustomFormatSpec {
        app: AppDialect::Radarr,
        name: "modern-era".to_owned(),
        specifications: vec![cf_spec(
            "year",
            "YearSpecification",
            false,
            true,
            [("min", json!(2020)), ("max", json!(2026))],
        )],
    };
    let year_engine = ScoringEngine::from_custom_formats(&[year_cf]).expect("compile year cf");
    let profile = simple_profile([("modern-era", 100)]);
    let mut release = ParsedRelease {
        raw_title: "Film.2024.1080p.BluRay-GRP".to_owned(),
        year: Some(2024),
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let dec_in = year_engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, release.clone()),
        )
        .expect("eval year in range");
    assert_eq!(dec_in.total_score, 100);

    release.year = Some(2015);
    let dec_out = year_engine
        .evaluate(
            &profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, release),
        )
        .expect("eval year out of range");
    assert_eq!(dec_out.total_score, 0);
}
