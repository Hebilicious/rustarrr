use std::collections::BTreeMap;

use rustarrr_domain::{ParsedRelease, Quality, QualitySource, ReleaseType, Resolution, RuleScore};
use rustarrr_policy::{
    AppDialect, CfSpecification, CustomFormatSpec, ExistingRelease, MultiSeasonPolicy,
    NativeQualityProfile, ProperUpgradePolicy, QualityModifier, QualityProfile, QualityProfileItem,
    RegoModuleSource, ReleaseEvaluationInput, ScoringEngine, ScoringMode,
    builtin_seadex_anime_pack, builtin_trash_pack, canonical_native_quality_name,
    canonical_source_name, compile_custom_formats, compile_rule_pack, native_anime_profile,
    native_media_profile, native_seadex_anime_pack, native_trash_pack,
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

fn make_release(
    raw_title: impl Into<String>,
    release_type: ReleaseType,
    source: QualitySource,
    resolution: Resolution,
    group: Option<&str>,
    languages: &[&str],
) -> ParsedRelease {
    ParsedRelease {
        raw_title: raw_title.into(),
        release_type,
        quality: Quality {
            source,
            resolution,
            ..Quality::default()
        },
        release_group: group.map(str::to_owned),
        languages: languages.iter().map(|s| (*s).to_owned()).collect(),
        ..ParsedRelease::default()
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

    let mut remux = make_release(
        "Film.2024.2160p.UHD.BluRay.REMUX.DV.TrueHD.7.1.Atmos-FraMeSToR",
        ReleaseType::Movie,
        QualitySource::BlurayRaw,
        Resolution::Uhd2160,
        Some("FraMeSToR"),
        &["English"],
    );
    remux.hdr = vec!["Dolby Vision".to_owned()];
    remux.audio_codec = Some("TrueHD".to_owned());
    remux.audio_channels = Some("7.1 Atmos".to_owned());

    let mut input = ReleaseEvaluationInput::native(remux);
    input.original_language = Some("English".to_owned());

    let decision = engine.evaluate_native(&profile, &input).expect("eval");
    assert!(decision.accepted, "rejections={:?}", decision.rejections);
    let names: Vec<&str> = decision
        .matched_rules
        .iter()
        .map(|r| r.rule_name.as_str())
        .collect();
    for expected in [
        "Legacy Radarr Remux",
        "Legacy Sonarr Remux",
        "Remux Tier 01",
        "Dolby Vision",
        "TrueHD Atmos",
        "quality:remux-2160p",
    ] {
        assert!(names.contains(&expected), "missing {expected} in {names:?}");
    }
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

cf_matched contains "Persisted Sonarr Remux Name" if {
    input.release.quality_name == "bluray-1080p remux"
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
            ("Persisted Sonarr Remux Name".to_owned(), 15),
        ]),
    };

    let remux = make_release(
        "Film.2024.1080p.BluRay.Remux-GRP",
        ReleaseType::Movie,
        QualitySource::BlurayRaw,
        Resolution::Fhd1080,
        Some("GRP"),
        &[],
    );
    let remux_dec = engine
        .evaluate(
            &legacy_profile,
            &ReleaseEvaluationInput::new(AppDialect::Radarr, remux.clone()),
        )
        .expect("eval remux");
    assert!(remux_dec.accepted);
    assert_eq!(remux_dec.total_score, 300);

    let sonarr_remux_dec = engine
        .evaluate(
            &legacy_profile,
            &ReleaseEvaluationInput::new(AppDialect::Sonarr, remux),
        )
        .expect("eval sonarr remux");
    assert!(sonarr_remux_dec.accepted);
    assert_eq!(sonarr_remux_dec.total_score, 315);

    let webdl = make_release(
        "Show.S01E01.1080p.WEB-DL-GRP",
        ReleaseType::SingleEpisode,
        QualitySource::WebDl,
        Resolution::Fhd1080,
        Some("GRP"),
        &[],
    );
    let webdl_dec = engine
        .evaluate(
            &legacy_profile,
            &ReleaseEvaluationInput::new(AppDialect::Sonarr, webdl),
        )
        .expect("eval webdl");
    assert!(webdl_dec.accepted);
    assert_eq!(webdl_dec.total_score, 50);

    let raw_hd = make_release(
        "Show.S01E01.1080i.HDTV.MPEG2-GRP",
        ReleaseType::SingleEpisode,
        QualitySource::Tv,
        Resolution::Fhd1080,
        Some("GRP"),
        &[],
    );
    let mut raw_hd_in = ReleaseEvaluationInput::new(AppDialect::Sonarr, raw_hd);
    raw_hd_in.quality_modifier = Some(QualityModifier::RawHd);
    let raw_hd_dec = engine
        .evaluate(&legacy_profile, &raw_hd_in)
        .expect("eval raw_hd");
    assert!(raw_hd_dec.accepted);
    assert_eq!(raw_hd_dec.total_score, 25);
}

#[test]
fn native_trash_and_seadex_packs_use_named_rejections_and_known_web_anime_groups() {
    let trash_engine =
        ScoringEngine::from_compiled_packs(&[native_trash_pack()]).expect("compile native trash");
    let media_profile = native_media_profile();

    for (rel, expected_rej) in [
        (
            make_release(
                "Film.2024.1080p.BluRay.x264-YTS",
                ReleaseType::Movie,
                QualitySource::Bluray,
                Resolution::Fhd1080,
                Some("YTS"),
                &["English"],
            ),
            "low_quality_group",
        ),
        (
            make_release(
                "Film.2024.1080p.BluRay.BDMV-GRP",
                ReleaseType::Movie,
                QualitySource::BrDisk,
                Resolution::Fhd1080,
                Some("GRP"),
                &["English"],
            ),
            "br_disk",
        ),
        (
            make_release(
                "Film.2024.1080p.WEB-DL.FRENCH-NTb",
                ReleaseType::Movie,
                QualitySource::WebDl,
                Resolution::Fhd1080,
                Some("NTb"),
                &["French"],
            ),
            "not_original_language",
        ),
    ] {
        let mut input = ReleaseEvaluationInput::native(rel);
        input.original_language = Some("English".to_owned());
        let dec = trash_engine
            .evaluate_native(&media_profile, &input)
            .expect("eval rejection");
        assert!(!dec.accepted);
        assert!(dec.rejections.contains(&expected_rej.to_owned()));
        assert!(dec.total_score >= 0);
    }

    let anime_engine = ScoringEngine::from_compiled_packs(&[native_seadex_anime_pack()])
        .expect("compile native seadex");
    let anime_profile = native_anime_profile();

    let mut hdtv_in = ReleaseEvaluationInput::native(make_release(
        "Show.S01E01.1080p.HDTV.x264-GRP",
        ReleaseType::SingleEpisode,
        QualitySource::Tv,
        Resolution::Fhd1080,
        Some("GRP"),
        &["Japanese"],
    ));
    hdtv_in.original_language = Some("Japanese".to_owned());
    let hdtv_dec = anime_engine
        .evaluate_native(&anime_profile, &hdtv_in)
        .expect("eval hdtv");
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
        let mut input = ReleaseEvaluationInput::native(make_release(
            format!("[{group}] Show - 12 (1080p).mkv"),
            ReleaseType::SingleEpisode,
            QualitySource::Unknown,
            Resolution::Fhd1080,
            Some(group),
            &["Japanese"],
        ));
        input.original_language = Some("Japanese".to_owned());
        let dec = anime_engine
            .evaluate_native(&anime_profile, &input)
            .unwrap_or_else(|e| panic!("eval {group}: {e}"));
        assert!(dec.accepted, "known WEB group {group} rejected: {dec:?}");
        assert!(dec.matched_rules.contains(&RuleScore {
            rule_name: "quality:webdl-1080p".to_owned(),
            score: 1_000,
        }));
    }

    for (rel, expected_rej) in [
        (
            make_release(
                "[RandomUntrustedGroup] Show - 12 (1080p).mkv",
                ReleaseType::SingleEpisode,
                QualitySource::Unknown,
                Resolution::Fhd1080,
                Some("RandomUntrustedGroup"),
                &["Japanese"],
            ),
            "quality_not_allowed",
        ),
        (
            make_release(
                "[SubsPlease] Show - 12 (1080p) Japanese Sub.mkv",
                ReleaseType::SingleEpisode,
                QualitySource::Unknown,
                Resolution::Fhd1080,
                Some("SubsPlease"),
                &["Japanese"],
            ),
            "japanese_sub_only",
        ),
        (
            make_release(
                "[SubsPlease] Show - 12 (480p).mkv",
                ReleaseType::SingleEpisode,
                QualitySource::Unknown,
                Resolution::Sd480,
                Some("SubsPlease"),
                &["Japanese"],
            ),
            "quality_not_allowed",
        ),
    ] {
        let mut input = ReleaseEvaluationInput::native(rel);
        input.original_language = Some("Japanese".to_owned());
        let dec = anime_engine
            .evaluate_native(&anime_profile, &input)
            .expect("eval anime rejection");
        assert!(!dec.accepted);
        assert!(dec.rejections.contains(&expected_rej.to_owned()));
        assert!(dec.total_score >= 0);
    }
}

#[test]
fn native_attribute_weighted_ranks_without_quality_group_hacks_and_preserves_legacy_deser() {
    let engine =
        ScoringEngine::from_compiled_packs(&[native_trash_pack()]).expect("compile native trash");
    let profile = native_media_profile();

    let legacy_json = serde_json::to_value(&profile.profile).expect("serialize legacy profile");
    let deser_default: NativeQualityProfile =
        serde_json::from_value(legacy_json).expect("deser legacy json into NativeQualityProfile");
    assert_eq!(deser_default.scoring_mode, ScoringMode::QualityFirst);
    assert_eq!(
        deser_default.multi_season_policy,
        MultiSeasonPolicy::AllContainedWanted
    );

    let mut top_webdl = make_release(
        "Show.S01E01.1080p.WEB-DL.DV.H.265-FLUX",
        ReleaseType::SingleEpisode,
        QualitySource::WebDl,
        Resolution::Fhd1080,
        Some("FLUX"),
        &["English"],
    );
    top_webdl.hdr = vec!["Dolby Vision".to_owned()];
    let mut top_webdl_in = ReleaseEvaluationInput::native(top_webdl);
    top_webdl_in.original_language = Some("English".to_owned());
    let webdl_dec = engine
        .evaluate_native(&profile, &top_webdl_in)
        .expect("eval top webdl");
    assert!(webdl_dec.accepted);
    assert_eq!(webdl_dec.total_score, 1_000 + 1_700 + 1_500);

    let mut bd_over_webdl = ReleaseEvaluationInput::native(make_release(
        "Show.S01E01.1080p.BluRay.x264-RandomGrp",
        ReleaseType::SingleEpisode,
        QualitySource::Bluray,
        Resolution::Fhd1080,
        Some("RandomGrp"),
        &["English"],
    ));
    bd_over_webdl.original_language = Some("English".to_owned());
    bd_over_webdl.existing = Some(ExistingRelease {
        quality_name: "WEBDL-1080p".to_owned(),
        cf_score: webdl_dec.total_score,
        proper: false,
        repack: false,
        real: 0,
        embedded_subtitle_languages: Vec::new(),
    });
    let bd_dec = engine
        .evaluate_native(&profile, &bd_over_webdl)
        .expect("eval mediocre bluray over top webdl");
    assert!(!bd_dec.accepted);
    assert_eq!(bd_dec.rejections, vec!["not_an_upgrade_cf_score"]);

    let mut webdl_over_bd = top_webdl_in.clone();
    webdl_over_bd.existing = Some(ExistingRelease {
        quality_name: "Bluray-1080p".to_owned(),
        cf_score: 1_200,
        proper: false,
        repack: false,
        real: 0,
        embedded_subtitle_languages: Vec::new(),
    });
    assert!(
        engine
            .evaluate_native(&profile, &webdl_over_bd)
            .expect("eval top webdl over mediocre bluray")
            .accepted
    );

    let mut pure_score_profile = profile;
    pure_score_profile.quality_weights.clear();
    let pure_dec = engine
        .evaluate_native(&pure_score_profile, &top_webdl_in)
        .expect("eval unweighted native mode");
    assert!(pure_dec.accepted);
    assert_eq!(pure_dec.total_score, 1_700 + 1_500);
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
        embedded_subtitle_languages: Vec::new(),
    };

    let mut same_repack = make_release(
        "Show.S01E01.1080p.WEB-DL.REPACK-NTb",
        ReleaseType::SingleEpisode,
        QualitySource::WebDl,
        Resolution::Fhd1080,
        Some("ntb"),
        &[],
    );
    same_repack.quality.repack = true;
    let mut same_in = ReleaseEvaluationInput::native(same_repack);
    same_in.existing = Some(base_existing.clone());
    same_in.existing_release_group = Some("NTb".to_owned());
    assert!(
        engine
            .evaluate_native(&profile, &same_in)
            .expect("eval case-insensitive same-group repack")
            .accepted
    );

    let mut other_equal_proper = make_release(
        "Show.S01E01.1080p.WEB-DL.PROPER-FLUX",
        ReleaseType::SingleEpisode,
        QualitySource::WebDl,
        Resolution::Fhd1080,
        Some("FLUX"),
        &[],
    );
    other_equal_proper.quality.proper = true;
    let mut other_equal_in = ReleaseEvaluationInput::native(other_equal_proper);
    other_equal_in.existing = Some(base_existing.clone());
    other_equal_in.existing_release_group = Some("NTb".to_owned());

    let mut native_omitted_proper_json =
        serde_json::to_value(&profile.profile).expect("serialize profile");
    native_omitted_proper_json["scoring_mode"] = json!("native_attribute_weighted");
    native_omitted_proper_json["quality_weights"] = json!({"WEBDL-1080p": 1000});
    let deser_native: NativeQualityProfile =
        serde_json::from_value(native_omitted_proper_json).expect("deser native profile");
    assert!(
        !engine
            .evaluate_native(&deser_native, &other_equal_in)
            .expect("omitted proper_upgrade_policy in native JSON must default to SameGroupOrHigherScore")
            .accepted
    );

    let mut higher_only_profile = profile.clone();
    higher_only_profile.proper_upgrade_policy = Some(ProperUpgradePolicy::HigherScoreOnly);
    assert!(
        !engine
            .evaluate_native(&higher_only_profile, &same_in)
            .expect("eval higher_score_only rejects equal-score same-group repack")
            .accepted
    );

    let mut better_other_proper = make_release(
        "Show.S01E01.1080p.WEB-DL.PROPER.DV-FLUX",
        ReleaseType::SingleEpisode,
        QualitySource::WebDl,
        Resolution::Fhd1080,
        Some("FLUX"),
        &[],
    );
    better_other_proper.quality.proper = true;
    better_other_proper.hdr = vec!["Dolby Vision".to_owned()];
    let mut better_other_in = ReleaseEvaluationInput::native(better_other_proper);
    better_other_in.existing = Some(base_existing);
    better_other_in.existing_release_group = Some("NTb".to_owned());

    let mut disabled_profile = profile;
    disabled_profile.proper_upgrade_policy = Some(ProperUpgradePolicy::Disabled);
    assert!(
        !engine
            .evaluate_native(&disabled_profile, &better_other_in)
            .expect("eval disabled proper at cutoff")
            .accepted
    );
}
