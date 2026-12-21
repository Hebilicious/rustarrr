use std::collections::BTreeMap;

use rustarrr_domain::{ParsedRelease, Quality, QualitySource, ReleaseType, Resolution, RuleScore};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, ExistingRelease, MultiSeasonPolicy,
    NativeQualityProfile, ProperUpgradePolicy, QualityModifier, QualityProfile, QualityProfileItem,
    RegoModuleSource, ReleaseEvaluationInput, ScoringEngine, ScoringMode,
    builtin_seadex_anime_pack, builtin_trash_pack, canonical_native_quality_name,
    canonical_source_name, compile_custom_formats, compile_rule_pack, known_web_anime_source_pack,
    native_anime_profile, native_media_profile, native_seadex_anime_pack, native_trash_pack,
};
use serde_json::json;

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

#[test]
fn compiled_legacy_cfs_are_dialect_free_and_compose_with_native_packs() {
    let radarr_remux = CustomFormatSpec {
        app: AppDialect::Radarr,
        name: "Legacy Radarr Remux".to_owned(),
        specifications: vec![
            cf_spec(
                "bd",
                "SourceSpecification",
                false,
                true,
                [("value", json!(9))],
            ),
            cf_spec(
                "remux",
                "QualityModifierSpecification",
                false,
                true,
                [("value", json!(5))],
            ),
        ],
    };
    let sonarr_remux = CustomFormatSpec {
        app: AppDialect::Sonarr,
        name: "Legacy Sonarr Remux".to_owned(),
        specifications: vec![cf_spec(
            "bdraw",
            "SourceSpecification",
            false,
            true,
            [("value", json!(7))],
        )],
    };

    let compiled_rego =
        compile_custom_formats(&[radarr_remux, sonarr_remux]).expect("compile legacy cfs");

    let dialect_guard_rego = r#"package rustarrr.rules
import rego.v1
custom_rejections contains "unexpected_dialect_in_native_input" if {
    input.dialect != null
}
"#
    .to_owned();

    let legacy_trash = compile_rule_pack(&builtin_trash_pack(AppDialect::Radarr)).unwrap();
    let legacy_seadex = compile_rule_pack(&builtin_seadex_anime_pack()).unwrap();
    let engine = ScoringEngine::from_rego_modules(vec![
        RegoModuleSource {
            id: "legacy_remux.rego".to_owned(),
            content: compiled_rego,
        },
        RegoModuleSource {
            id: "legacy_trash.rego".to_owned(),
            content: legacy_trash.rego_source,
        },
        RegoModuleSource {
            id: "legacy_seadex.rego".to_owned(),
            content: legacy_seadex.rego_source,
        },
        RegoModuleSource {
            id: "native_trash.rego".to_owned(),
            content: native_trash_pack().rego_source,
        },
        RegoModuleSource {
            id: "native_seadex.rego".to_owned(),
            content: native_seadex_anime_pack().rego_source,
        },
        RegoModuleSource {
            id: "dialect_guard.rego".to_owned(),
            content: dialect_guard_rego,
        },
    ])
    .expect("native and legacy packs must compose in one ScoringEngine without collisions");

    let mut profile = native_media_profile();
    profile
        .profile
        .format_scores
        .insert("Legacy Radarr Remux".to_owned(), 11);
    profile
        .profile
        .format_scores
        .insert("Legacy Sonarr Remux".to_owned(), 13);

    let remux = ParsedRelease {
        raw_title: "Film.2024.2160p.UHD.BluRay.REMUX.DV.TrueHD.7.1.Atmos-FraMeSToR".to_owned(),
        release_type: ReleaseType::Movie,
        quality: Quality {
            source: QualitySource::BlurayRaw,
            resolution: Resolution::Uhd2160,
            ..Quality::default()
        },
        hdr: vec!["Dolby Vision".to_owned()],
        audio_codec: Some("TrueHD".to_owned()),
        audio_channels: Some("7.1 Atmos".to_owned()),
        release_group: Some("FraMeSToR".to_owned()),
        languages: vec!["English".to_owned()],
        ..ParsedRelease::default()
    };

    let mut input = ReleaseEvaluationInput::native(remux);
    input.original_language = Some("English".to_owned());

    let decision = engine.evaluate_native(&profile, &input).expect("eval");
    assert!(decision.accepted, "rejections={:?}", decision.rejections);
    let names: Vec<&str> = decision
        .matched_rules
        .iter()
        .map(|r| r.rule_name.as_str())
        .collect();
    assert!(names.contains(&"Legacy Radarr Remux"));
    assert!(names.contains(&"Legacy Sonarr Remux"));
    assert!(names.contains(&"Remux Tier 01"));
    assert!(names.contains(&"Dolby Vision"));
    assert!(names.contains(&"TrueHD Atmos"));
    assert!(names.contains(&"quality:remux-2160p"));
    assert_eq!(
        decision.matched_rules.iter().map(|r| r.score).sum::<i32>(),
        decision.total_score
    );

    assert_eq!(
        canonical_source_name(QualitySource::BlurayRaw, QualityModifier::None),
        "bluray_remux"
    );
    assert_eq!(
        canonical_source_name(QualitySource::Bluray, QualityModifier::Remux),
        "bluray_remux"
    );
    assert_eq!(
        canonical_source_name(QualitySource::Tv, QualityModifier::RawHd),
        "tv_raw"
    );
    assert_eq!(
        canonical_native_quality_name(
            &Quality {
                source: QualitySource::BlurayRaw,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            None,
        ),
        "Remux-1080p"
    );
}

#[test]
fn persisted_legacy_rego_modules_and_remux_aliases_remain_compatible() {
    let frozen_persisted_rego = r#"package rustarrr.cf

import rego.v1
import data.rustarrr.cf_helpers as h

cf_matched contains "Persisted Radarr Bluray" if {
    h.source_matches("radarr", "bluray")
    h.modifier_matches("remux")
}

cf_matched contains "Persisted Sonarr BlurayRaw" if {
    h.source_matches("sonarr", "bluray_raw")
}

cf_matched contains "Persisted Sonarr WebDl" if {
    h.source_matches("sonarr", "web_dl")
}

cf_matched contains "Persisted Sonarr Tv" if {
    h.source_matches("sonarr", "tv")
}
"#
    .to_owned();

    let engine = ScoringEngine::from_rego_modules(vec![RegoModuleSource {
        id: "persisted_from_surreal.rego".to_owned(),
        content: frozen_persisted_rego,
    }])
    .expect("frozen pre-RARR-25 persisted Rego must still compile");

    let legacy_profile = QualityProfile {
        name: "Legacy".to_owned(),
        upgrade_allowed: false,
        cutoff_name: None,
        min_format_score: 0,
        cutoff_format_score: 0,
        min_upgrade_format_score: 1,
        items: vec![
            QualityProfileItem::leaf("Bluray-1080p Remux", true),
            QualityProfileItem::leaf("WEBDL-1080p", true),
            QualityProfileItem::leaf("Raw-HD", true),
        ],
        format_scores: BTreeMap::from([
            ("Persisted Radarr Bluray".to_owned(), 100),
            ("Persisted Sonarr BlurayRaw".to_owned(), 200),
            ("Persisted Sonarr WebDl".to_owned(), 50),
            ("Persisted Sonarr Tv".to_owned(), 25),
        ]),
    };

    let remux = ParsedRelease {
        raw_title: "Film.2024.1080p.BluRay.Remux-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::BlurayRaw,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let remux_dec = engine
        .evaluate(
            &legacy_profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, remux),
        )
        .expect("evaluate persisted rego on remux");
    assert!(remux_dec.accepted);
    assert_eq!(remux_dec.total_score, 300);

    let webdl = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let webdl_dec = engine
        .evaluate(
            &legacy_profile,
            &ReleaseEvaluationInput::new(AppDialect::Sonarr, webdl),
        )
        .expect("evaluate persisted rego on webdl");
    assert!(webdl_dec.accepted);
    assert_eq!(webdl_dec.total_score, 50);

    let raw_hd = ParsedRelease {
        raw_title: "Show.S01E01.1080i.HDTV.MPEG2-GRP".to_owned(),
        quality: Quality {
            source: QualitySource::Tv,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        ..ParsedRelease::default()
    };
    let mut raw_hd_in = ReleaseEvaluationInput::new(AppDialect::Sonarr, raw_hd);
    raw_hd_in.quality_modifier = Some(QualityModifier::RawHd);
    let raw_hd_dec = engine
        .evaluate(&legacy_profile, &raw_hd_in)
        .expect("evaluate persisted rego on raw_hd");
    assert!(raw_hd_dec.accepted);
    assert_eq!(raw_hd_dec.total_score, 25);
}

#[test]
fn native_trash_and_seadex_packs_use_named_rejections_and_known_web_anime_groups() {
    let trash_engine =
        ScoringEngine::from_compiled_packs(&[native_trash_pack()]).expect("compile native trash");
    let media_profile = native_media_profile();

    let lq_release = ParsedRelease {
        raw_title: "Film.2024.1080p.BluRay.x264-YTS".to_owned(),
        release_type: ReleaseType::Movie,
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        release_group: Some("YTS".to_owned()),
        languages: vec!["English".to_owned()],
        ..ParsedRelease::default()
    };
    let mut lq_in = ReleaseEvaluationInput::native(lq_release);
    lq_in.original_language = Some("English".to_owned());
    let lq_dec = trash_engine
        .evaluate_native(&media_profile, &lq_in)
        .expect("eval lq");
    assert!(!lq_dec.accepted);
    assert!(lq_dec.rejections.contains(&"low_quality_group".to_owned()));
    assert!(
        lq_dec.total_score >= 0,
        "named rejections must not rely on -10000 score hacks"
    );

    let br_disk = ParsedRelease {
        raw_title: "Film.2024.1080p.BluRay.BDMV-GRP".to_owned(),
        release_type: ReleaseType::Movie,
        quality: Quality {
            source: QualitySource::BrDisk,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        languages: vec!["English".to_owned()],
        ..ParsedRelease::default()
    };
    let br_dec = trash_engine
        .evaluate_native(&media_profile, &ReleaseEvaluationInput::native(br_disk))
        .expect("eval br_disk");
    assert!(!br_dec.accepted);
    assert!(br_dec.rejections.contains(&"br_disk".to_owned()));

    let wrong_lang = ParsedRelease {
        raw_title: "Film.2024.1080p.WEB-DL.FRENCH-NTb".to_owned(),
        release_type: ReleaseType::Movie,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        release_group: Some("NTb".to_owned()),
        languages: vec!["French".to_owned()],
        ..ParsedRelease::default()
    };
    let mut wrong_lang_in = ReleaseEvaluationInput::native(wrong_lang);
    wrong_lang_in.original_language = Some("English".to_owned());
    let wrong_lang_dec = trash_engine
        .evaluate_native(&media_profile, &wrong_lang_in)
        .expect("eval wrong lang");
    assert!(!wrong_lang_dec.accepted);
    assert!(
        wrong_lang_dec
            .rejections
            .contains(&"not_original_language".to_owned())
    );

    let anime_engine = ScoringEngine::from_compiled_packs(&[native_seadex_anime_pack()])
        .expect("compile native seadex");
    let anime_profile = native_anime_profile();

    let hdtv_rel = ParsedRelease {
        raw_title: "Show.S01E01.1080p.HDTV.x264-GRP".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::Tv,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let mut hdtv_in = ReleaseEvaluationInput::native(hdtv_rel);
    hdtv_in.original_language = Some("Japanese".to_owned());
    let hdtv_dec = anime_engine
        .evaluate_native(&anime_profile, &hdtv_in)
        .expect("eval hdtv on native anime profile");
    assert!(!hdtv_dec.accepted);
    assert_eq!(hdtv_dec.rejections, vec!["quality_not_allowed"]);

    for group in [
        "SubsPlease",
        "Erai-raws",
        "HorribleSubs",
        "EMBER",
        "Judas",
        "ASW",
        "SubsPlus+",
    ] {
        let rel = ParsedRelease {
            raw_title: format!("[{group}] Show - 12 (1080p).mkv"),
            release_type: ReleaseType::SingleEpisode,
            quality: Quality {
                source: QualitySource::Unknown,
                resolution: Resolution::Fhd1080,
                ..Quality::default()
            },
            release_group: Some(group.to_owned()),
            languages: vec!["Japanese".to_owned()],
            ..ParsedRelease::default()
        };
        let mut input = ReleaseEvaluationInput::native(rel);
        input.original_language = Some("Japanese".to_owned());
        let dec = anime_engine
            .evaluate_native(&anime_profile, &input)
            .unwrap_or_else(|e| panic!("eval {group}: {e}"));
        assert!(
            dec.accepted,
            "known WEB anime group {group} with (unknown, 1080p) must qualify as web_dl 1080p: {dec:?}"
        );
        assert!(dec.matched_rules.contains(&RuleScore {
            rule_name: "quality:webdl-1080p".to_owned(),
            score: 1_000,
        }));
    }

    let unknown_group = ParsedRelease {
        raw_title: "[RandomUntrustedGroup] Show - 12 (1080p).mkv".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::Unknown,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        release_group: Some("RandomUntrustedGroup".to_owned()),
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let mut unk_in = ReleaseEvaluationInput::native(unknown_group);
    unk_in.original_language = Some("Japanese".to_owned());
    let unk_dec = anime_engine
        .evaluate_native(&anime_profile, &unk_in)
        .expect("eval unknown group");
    assert!(!unk_dec.accepted);
    assert_eq!(unk_dec.rejections, vec!["quality_not_allowed"]);

    let jpn_sub = ParsedRelease {
        raw_title: "[SubsPlease] Show - 12 (1080p) Japanese Sub.mkv".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::Unknown,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        release_group: Some("SubsPlease".to_owned()),
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let mut jpn_in = ReleaseEvaluationInput::native(jpn_sub);
    jpn_in.original_language = Some("Japanese".to_owned());
    let jpn_dec = anime_engine
        .evaluate_native(&anime_profile, &jpn_in)
        .expect("eval jpn sub");
    assert!(!jpn_dec.accepted);
    assert!(jpn_dec.rejections.contains(&"japanese_sub_only".to_owned()));
    assert!(jpn_dec.total_score >= 0);

    let sd_subsplease = ParsedRelease {
        raw_title: "[SubsPlease] Show - 12 (480p).mkv".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::Unknown,
            resolution: Resolution::Sd480,
            ..Quality::default()
        },
        release_group: Some("SubsPlease".to_owned()),
        languages: vec!["Japanese".to_owned()],
        ..ParsedRelease::default()
    };
    let sd_dec = anime_engine
        .evaluate_native(
            &anime_profile,
            &ReleaseEvaluationInput::native(sd_subsplease),
        )
        .expect("eval 480p subsplease");
    assert!(!sd_dec.accepted);
    assert_eq!(sd_dec.rejections, vec!["quality_not_allowed"]);

    let standalone_web_engine =
        ScoringEngine::from_compiled_packs(&[known_web_anime_source_pack()])
            .expect("standalone web anime source pack");
    let standalone_dec = standalone_web_engine
        .evaluate_native(
            &anime_profile,
            &ReleaseEvaluationInput::native(ParsedRelease {
                raw_title: "[SubsPlease] Show - 12 (1080p).mkv".to_owned(),
                release_type: ReleaseType::SingleEpisode,
                quality: Quality {
                    source: QualitySource::Unknown,
                    resolution: Resolution::Fhd1080,
                    ..Quality::default()
                },
                release_group: Some("SubsPlease".to_owned()),
                ..ParsedRelease::default()
            }),
        )
        .expect("eval standalone");
    assert!(standalone_dec.accepted);
    assert_eq!(standalone_dec.total_score, 1_000);
}

#[test]
fn native_attribute_weighted_and_score_first_modes_rank_without_quality_group_hacks() {
    let engine =
        ScoringEngine::from_compiled_packs(&[native_trash_pack()]).expect("compile native trash");
    let profile = native_media_profile();

    let legacy_json = serde_json::to_value(&profile.profile).expect("serialize legacy profile");
    let deser_default: NativeQualityProfile =
        serde_json::from_value(legacy_json).expect("deser legacy json into NativeQualityProfile");
    assert_eq!(deser_default.scoring_mode, ScoringMode::QualityFirst);
    assert_eq!(
        deser_default.effective_proper_upgrade_policy(),
        ProperUpgradePolicy::LegacyAnyGroup
    );
    assert_eq!(
        deser_default.multi_season_policy,
        MultiSeasonPolicy::AllContainedWanted
    );

    let mut native_omitted_proper =
        serde_json::to_value(&profile.profile).expect("serialize base profile");
    native_omitted_proper["scoring_mode"] = json!("native_attribute_weighted");
    let deser_native: NativeQualityProfile =
        serde_json::from_value(native_omitted_proper).expect("deser native json");
    assert_eq!(
        deser_native.effective_proper_upgrade_policy(),
        ProperUpgradePolicy::SameGroupOrHigherScore
    );

    let top_webdl = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL.DV.H.265-FLUX".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        hdr: vec!["Dolby Vision".to_owned()],
        release_group: Some("FLUX".to_owned()),
        languages: vec!["English".to_owned()],
        ..ParsedRelease::default()
    };
    let mut top_webdl_in = ReleaseEvaluationInput::native(top_webdl);
    top_webdl_in.original_language = Some("English".to_owned());
    let webdl_dec = engine
        .evaluate_native(&profile, &top_webdl_in)
        .expect("eval top webdl");
    assert!(webdl_dec.accepted);
    assert_eq!(webdl_dec.total_score, 1_000 + 1_700 + 1_500);

    let mediocre_bluray = ParsedRelease {
        raw_title: "Show.S01E01.1080p.BluRay.x264-RandomGrp".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::Bluray,
            resolution: Resolution::Fhd1080,
            ..Quality::default()
        },
        release_group: Some("RandomGrp".to_owned()),
        languages: vec!["English".to_owned()],
        ..ParsedRelease::default()
    };
    let mut bd_over_webdl = ReleaseEvaluationInput::native(mediocre_bluray);
    bd_over_webdl.original_language = Some("English".to_owned());
    bd_over_webdl.existing = Some(ExistingRelease {
        quality_name: "WEBDL-1080p".to_owned(),
        cf_score: webdl_dec.total_score,
        proper: false,
        repack: false,
        real: 0,
    });
    let bd_dec = engine
        .evaluate_native(&profile, &bd_over_webdl)
        .expect("eval mediocre bluray over top webdl");
    assert!(
        !bd_dec.accepted,
        "mediocre BluRay (1200) must not clobber top DV WEB-DL (4200)"
    );
    assert_eq!(bd_dec.rejections, vec!["not_an_upgrade_cf_score"]);

    let mut webdl_over_bd = top_webdl_in.clone();
    webdl_over_bd.existing = Some(ExistingRelease {
        quality_name: "Bluray-1080p".to_owned(),
        cf_score: 1_200,
        proper: false,
        repack: false,
        real: 0,
    });
    let upgrade_dec = engine
        .evaluate_native(&profile, &webdl_over_bd)
        .expect("eval top webdl over mediocre bluray");
    assert!(
        upgrade_dec.accepted,
        "top DV WEB-DL (4200) must upgrade mediocre BluRay (1200) in native mode"
    );

    let mut score_first_profile = profile.clone();
    score_first_profile.scoring_mode = ScoringMode::ScoreFirst;
    let sf_dec = engine
        .evaluate_native(&score_first_profile, &top_webdl_in)
        .expect("eval score_first");
    assert!(sf_dec.accepted);
    assert_eq!(sf_dec.total_score, 1_700 + 1_500);
}

#[test]
fn proper_and_repack_upgrades_are_policy_controlled() {
    let engine =
        ScoringEngine::from_compiled_packs(&[native_trash_pack()]).expect("compile native trash");
    let mut profile = native_media_profile();
    profile.profile.cutoff_format_score = 2_700;

    let base_existing = ExistingRelease {
        quality_name: "WEBDL-1080p".to_owned(),
        cf_score: 2_700,
        proper: false,
        repack: false,
        real: 0,
    };

    let same_group_repack = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL.REPACK-NTb".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            repack: true,
            ..Quality::default()
        },
        release_group: Some("ntb".to_owned()),
        ..ParsedRelease::default()
    };
    let mut same_in = ReleaseEvaluationInput::native(same_group_repack);
    same_in.existing = Some(base_existing.clone());
    same_in.existing_release_group = Some("NTb".to_owned());
    assert!(
        engine
            .evaluate_native(&profile, &same_in)
            .expect("eval same group repack")
            .accepted,
        "same release group REPACK with equal score must be accepted"
    );

    let worse_group_proper = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL.PROPER-RandomGrp".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            proper: true,
            ..Quality::default()
        },
        release_group: Some("RandomGrp".to_owned()),
        ..ParsedRelease::default()
    };
    let mut worse_in = ReleaseEvaluationInput::native(worse_group_proper);
    worse_in.existing = Some(base_existing.clone());
    worse_in.existing_release_group = Some("NTb".to_owned());
    let worse_dec = engine
        .evaluate_native(&profile, &worse_in)
        .expect("eval worse group proper");
    assert!(
        !worse_dec.accepted,
        "worse group PROPER must never clobber superior release"
    );

    let equal_other_group_proper = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL.PROPER-FLUX".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            proper: true,
            ..Quality::default()
        },
        release_group: Some("FLUX".to_owned()),
        ..ParsedRelease::default()
    };
    let mut equal_other_in = ReleaseEvaluationInput::native(equal_other_group_proper);
    equal_other_in.existing = Some(base_existing.clone());
    equal_other_in.existing_release_group = Some("NTb".to_owned());
    assert!(
        !engine
            .evaluate_native(&profile, &equal_other_in)
            .expect("eval equal different group proper")
            .accepted,
        "different group PROPER with equal score must not churn"
    );

    let mut score_mode_on_legacy_eval = equal_other_in.clone();
    score_mode_on_legacy_eval.scoring_mode = Some(ScoringMode::NativeAttributeWeighted);
    score_mode_on_legacy_eval.quality_weights = profile.quality_weights.clone();
    assert!(
        !engine
            .evaluate(&profile.profile, &score_mode_on_legacy_eval)
            .expect("evaluate() with native scoring_mode must default to SameGroupOrHigherScore")
            .accepted
    );

    let better_other_group_proper = ParsedRelease {
        raw_title: "Show.S01E01.1080p.WEB-DL.PROPER.DV-FLUX".to_owned(),
        release_type: ReleaseType::SingleEpisode,
        quality: Quality {
            source: QualitySource::WebDl,
            resolution: Resolution::Fhd1080,
            proper: true,
            ..Quality::default()
        },
        hdr: vec!["Dolby Vision".to_owned()],
        release_group: Some("FLUX".to_owned()),
        ..ParsedRelease::default()
    };
    let mut better_other_in = ReleaseEvaluationInput::native(better_other_group_proper);
    better_other_in.existing = Some(base_existing);
    better_other_in.existing_release_group = Some("NTb".to_owned());
    assert!(
        engine
            .evaluate_native(&profile, &better_other_in)
            .expect("eval better different group proper")
            .accepted,
        "different group PROPER with strictly higher score must be accepted"
    );

    let mut higher_only_profile = profile.clone();
    higher_only_profile.proper_upgrade_policy = Some(ProperUpgradePolicy::HigherScoreOnly);
    assert!(
        !engine
            .evaluate_native(&higher_only_profile, &same_in)
            .expect("eval higher_score_only same group equal score")
            .accepted
    );

    let mut disabled_profile = profile.clone();
    disabled_profile.proper_upgrade_policy = Some(ProperUpgradePolicy::Disabled);
    assert!(
        !engine
            .evaluate_native(&disabled_profile, &better_other_in)
            .expect("eval disabled proper at cutoff")
            .accepted
    );

    let deny_engine = ScoringEngine::from_rego_modules(vec![
        RegoModuleSource {
            id: "native_trash.rego".to_owned(),
            content: native_trash_pack().rego_source,
        },
        RegoModuleSource {
            id: "deny_proper.rego".to_owned(),
            content: r#"package rustarrr.rules
import rego.v1
deny_proper_upgrade if { true }
"#
            .to_owned(),
        },
    ])
    .expect("compile deny_proper");
    assert!(
        !deny_engine
            .evaluate_native(&profile, &same_in)
            .expect("rego deny_proper_upgrade")
            .accepted
    );
}
