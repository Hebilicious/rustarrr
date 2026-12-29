use std::collections::{BTreeSet, HashMap};

use proptest::prelude::*;
use rustarrr_domain::{MediaKind, ParsedRelease, QualitySource, Resolution};
use rustarrr_oracle::diff::{
    DiffField, IntentionalDeviationKind, combine_reports, diff_corpus, format_human_summary,
};
use rustarrr_oracle::privacy;
use rustarrr_oracle::schema::{CaseOrigin, ExpectationSource, OracleApp, OracleParseAnswer};
use rustarrr_oracle::{
    default_fixtures_dir, load_parse_corpus, load_policy_fixtures, run_offline_diff,
};

fn oracle_to_parsed(answer: &OracleParseAnswer, raw_title: &str) -> ParsedRelease {
    ParsedRelease {
        raw_title: raw_title.to_owned(),
        title: answer.title.clone(),
        year: answer.year,
        season: answer.season,
        seasons: Vec::new(),
        episodes: answer.episodes.clone(),
        absolute_episodes: answer.absolute_episodes.clone(),
        release_type: answer.release_type,
        quality: answer.quality.clone(),
        video_codec: None,
        hdr: Vec::new(),
        audio_codec: None,
        audio_channels: None,
        release_group: answer.release_group.clone(),
        languages: answer.languages.clone(),
        edition: answer.edition.clone(),
    }
}

#[test]
fn committed_fixtures_deserialize_and_pass_privacy_scan() {
    let dir = default_fixtures_dir();

    for name in [
        "radarr_parse_corpus.json",
        "sonarr_parse_corpus.json",
        "policy_scoring_fixtures.json",
    ] {
        let raw = std::fs::read_to_string(dir.join(name)).expect("read committed fixture");
        let violations = privacy::scan_text(&raw, &[]);
        assert!(
            violations.is_empty(),
            "privacy violations in {name}: {violations:?}"
        );
    }

    let radarr = load_parse_corpus(&dir.join("radarr_parse_corpus.json"))
        .expect("deserialize radarr corpus");
    assert_eq!(radarr.provenance.oracle_app, OracleApp::Radarr);
    assert!(!radarr.provenance.oracle_version.is_empty());
    assert_eq!(radarr.provenance.total_cases, radarr.cases.len());
    assert!(radarr.cases.len() >= 150);
    assert!(
        radarr
            .cases
            .iter()
            .any(|c| c.origin == CaseOrigin::LiveFeed)
    );
    assert!(
        radarr
            .cases
            .iter()
            .any(|c| c.origin == CaseOrigin::SyntheticEdgeCase)
    );

    let sonarr = load_parse_corpus(&dir.join("sonarr_parse_corpus.json"))
        .expect("deserialize sonarr corpus");
    assert_eq!(sonarr.provenance.oracle_app, OracleApp::Sonarr);
    assert!(!sonarr.provenance.oracle_version.is_empty());
    assert_eq!(sonarr.provenance.total_cases, sonarr.cases.len());
    assert!(sonarr.cases.len() >= 150);
    assert!(
        sonarr
            .cases
            .iter()
            .any(|c| c.origin == CaseOrigin::LiveFeed)
    );
    assert!(
        sonarr
            .cases
            .iter()
            .any(|c| c.origin == CaseOrigin::SyntheticEdgeCase)
    );

    let policy = load_policy_fixtures(&dir.join("policy_scoring_fixtures.json"))
        .expect("deserialize policy fixtures");
    assert!(!policy.provenance.radarr_version.is_empty());
    assert!(!policy.provenance.sonarr_version.is_empty());
    assert!(!policy.custom_formats.is_empty());
    assert!(!policy.quality_profiles.is_empty());
    assert!(
        policy
            .custom_formats
            .iter()
            .all(|cf| cf.name.starts_with("radarr-cf-") || cf.name.starts_with("sonarr-cf-"))
    );
    assert!(policy.quality_profiles.iter().all(|p| {
        p.name.starts_with("radarr-profile-") || p.name.starts_with("sonarr-profile-")
    }));
    assert!(
        policy
            .scoring_cases
            .iter()
            .all(|c| c.expectation_source == ExpectationSource::DerivedFromOracleProfileRules)
    );
    assert!(policy.quality_profiles.iter().all(|p| {
        p.items
            .iter()
            .filter(|i| !i.items.is_empty())
            .all(|i| i.name.starts_with("group-"))
    }));
    assert!(!policy.scoring_cases.is_empty());
    assert!(policy.scoring_cases.iter().any(|c| c.quality_allowed));
    assert!(policy.scoring_cases.iter().any(|c| !c.quality_allowed));
    assert!(
        policy
            .scoring_cases
            .iter()
            .any(|c| c.oracle_matched_custom_formats.len() > 1)
    );
    let distinct_scores: BTreeSet<i32> = policy
        .scoring_cases
        .iter()
        .map(|c| c.expected_cf_score)
        .collect();
    assert!(distinct_scores.len() >= 2);
    assert!(distinct_scores.iter().any(|&s| s < 0));
}

#[test]
fn privacy_scanner_rejects_known_sensitive_patterns() {
    let samples = [
        ("local_domain", "nas.local"),
        ("cluster_svc", "sonarr.media.svc"),
        ("media_path", "/media/movies/Film (2024)"),
        ("mnt_path", "/mnt/storage/series"),
        ("bearer_token", "Authorization: Bearer abc12345"),
        ("password_param", "password=hunter2"),
        ("windows_drive_path", "C:\\Users\\alice\\video.mkv"),
    ];
    for (rule, text) in samples {
        let violations = privacy::scan_text(text, &[]);
        assert!(
            violations.iter().any(|v| v.rule == rule),
            "expected {rule} for {text:?}, got {violations:?}"
        );
    }
    let clean = "Dune.Part.Two.2024.IMAX.2160p.UHD.BluRay.Remux.HDR.DV.TrueHD.7.1.Atmos-FraMeSToR";
    assert!(privacy::scan_text(clean, &["super-secret-token"]).is_empty());
}

fn arb_private_ipv4() -> impl Strategy<Value = String> {
    prop_oneof![
        (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| format!("10.{b}.{c}.{d}")),
        (any::<u8>(), any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| format!("127.{b}.{c}.{d}")),
        (16u8..=31, any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| format!("172.{b}.{c}.{d}")),
        (any::<u8>(), any::<u8>()).prop_map(|(c, d)| format!("192.168.{c}.{d}")),
        (64u8..=127, any::<u8>(), any::<u8>()).prop_map(|(b, c, d)| format!("100.{b}.{c}.{d}")),
        (any::<u8>(), any::<u8>()).prop_map(|(c, d)| format!("169.254.{c}.{d}")),
    ]
}

proptest! {
    #[test]
    fn privacy_scanner_catches_dotted_private_ipv4_and_never_leaks_secrets(
        ip in arb_private_ipv4(),
        prefix in prop_oneof![Just(""), Just("Show."), Just("host "), Just("[")],
        suffix in prop_oneof![Just(""), Just(".1080p.WEB-DL"), Just(".2024.mkv"), Just("]")],
        secret in "[A-Za-z0-9_-]{8,24}",
        mixed_pattern in prop_oneof![Just(".ts.net"), Just("https://"), Just("/home/"), Just("x-api-key")],
    ) {
        let dotted = format!("{prefix}{ip}{suffix}");
        let ip_violations = privacy::scan_text(&dotted, &[]);
        prop_assert!(
            ip_violations.iter().any(|v| v.rule == "private_ipv4"),
            "missed private_ipv4 in {dotted:?}: {ip_violations:?}"
        );

        let mixed = format!("line with {mixed_pattern} and {secret} and {ip}.720p");
        let mixed_violations = privacy::scan_text(&mixed, &[secret.as_str()]);
        prop_assert!(
            mixed_violations.iter().any(|v| v.rule == "runtime_secret_or_host"),
            "missed runtime secret in {mixed:?}"
        );
        prop_assert!(
            mixed_violations.iter().any(|v| v.rule == "private_ipv4"),
            "missed private_ipv4 in {mixed:?}"
        );
        for v in &mixed_violations {
            let rendered = v.to_string();
            prop_assert!(
                !rendered.contains(&secret) && !rendered.contains(&ip),
                "violation output leaked sensitive content: {rendered:?}"
            );
        }
    }
}

#[test]
fn diff_harness_reports_100_percent_on_self_and_categorizes_divergences() {
    let dir = default_fixtures_dir();
    let radarr =
        load_parse_corpus(&dir.join("radarr_parse_corpus.json")).expect("load radarr corpus");
    let sonarr =
        load_parse_corpus(&dir.join("sonarr_parse_corpus.json")).expect("load sonarr corpus");

    let lookup: HashMap<(&str, MediaKind), _> = radarr
        .cases
        .iter()
        .chain(sonarr.cases.iter())
        .map(|c| ((c.raw_title.as_str(), c.media_kind), &c.expected))
        .collect();

    let radarr_self = diff_corpus(&radarr, 15, 3, |title, kind| {
        oracle_to_parsed(lookup[&(title, kind)], title)
    });
    let sonarr_self = diff_corpus(&sonarr, 15, 3, |title, kind| {
        oracle_to_parsed(lookup[&(title, kind)], title)
    });
    let combined_self = combine_reports(vec![radarr_self, sonarr_self]);

    assert_eq!(combined_self.exact_matches, combined_self.total_cases);
    assert_eq!(combined_self.parity_pct, 100.0);
    for corpus in &combined_self.corpora {
        assert!(corpus.top_mismatches.is_empty());
        assert!(corpus.field_accuracy.iter().all(|f| f.parity_pct == 100.0));
        assert_eq!(
            corpus.unsupported_oracle_fields,
            vec!["video_codec", "hdr", "audio_codec", "audio_channels"]
        );
    }

    let degraded = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(lookup[&(title, kind)], title);
        if parsed.quality.source == QualitySource::WebDl {
            parsed.quality.source = QualitySource::Tv;
        }
        parsed.release_group = None;
        parsed
    });

    let expected_webdl = sonarr
        .cases
        .iter()
        .filter(|c| c.expected.quality.source == QualitySource::WebDl)
        .count();
    let expected_groups = sonarr
        .cases
        .iter()
        .filter(|c| c.expected.release_group.is_some())
        .count();
    assert!(expected_webdl > 0);
    assert!(expected_groups > 0);

    let source_acc = degraded
        .field_accuracy
        .iter()
        .find(|f| f.field == DiffField::QualitySource)
        .expect("quality_source accuracy");
    assert_eq!(source_acc.total - source_acc.matched, expected_webdl);

    let group_acc = degraded
        .field_accuracy
        .iter()
        .find(|f| f.field == DiffField::ReleaseGroup)
        .expect("release_group accuracy");
    assert_eq!(group_acc.total - group_acc.matched, expected_groups);

    let title_acc = degraded
        .field_accuracy
        .iter()
        .find(|f| f.field == DiffField::Title)
        .expect("title accuracy");
    assert_eq!(title_acc.parity_pct, 100.0);

    assert!(
        degraded
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::QualitySource
                && b.category == "WebDl->Tv"
                && b.count == expected_webdl)
    );
    assert!(
        degraded
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::ReleaseGroup
                && b.category == "missing_release_group"
                && b.count == expected_groups)
    );
}

#[test]
fn offline_diff_is_deterministic() {
    let dir = default_fixtures_dir();
    let first = run_offline_diff(&dir, 10, 2).expect("first offline diff");
    let second = run_offline_diff(&dir, 10, 2).expect("second offline diff");

    let first_json = serde_json::to_string_pretty(&first).expect("serialize first");
    let second_json = serde_json::to_string_pretty(&second).expect("serialize second");
    assert_eq!(first_json, second_json);
    assert_eq!(format_human_summary(&first), format_human_summary(&second));

    assert!(first.total_cases >= 300);
    assert_eq!(first.corpora.len(), 2);
    for corpus in &first.corpora {
        assert_eq!(corpus.field_accuracy.len(), DiffField::ALL.len());
    }
}

#[test]
fn intentional_deviations_separate_honest_parsing_from_regressions() {
    let dir = default_fixtures_dir();
    let report = run_offline_diff(&dir, 15, 3).expect("offline diff");

    assert!(report.intentional_deviation_cases > 0);
    assert_eq!(
        report.exact_matches + report.intentional_deviation_cases + report.regression_cases,
        report.total_cases
    );

    for corpus in &report.corpora {
        assert!(
            corpus
                .intentional_deviations
                .iter()
                .any(|d| d.kind == IntentionalDeviationKind::HonestUnknownSource
                    && !d.provenance.is_empty()
                    && !d.rationale.is_empty()),
            "expected honest_unknown_source deviations in {:?}",
            corpus.oracle_app
        );
        assert!(
            corpus.intentional_deviations.iter().any(|d| d.kind
                == IntentionalDeviationKind::HonestUnknownResolution
                && !d.provenance.is_empty()
                && !d.rationale.is_empty()),
            "expected honest_unknown_resolution deviations in {:?}",
            corpus.oracle_app
        );

        let src_acc = corpus
            .field_accuracy
            .iter()
            .find(|f| f.field == DiffField::QualitySource)
            .expect("quality_source accuracy");
        assert_eq!(src_acc.effective_parity_pct, 100.0);

        let res_acc = corpus
            .field_accuracy
            .iter()
            .find(|f| f.field == DiffField::Resolution)
            .expect("resolution accuracy");
        assert_eq!(res_acc.effective_parity_pct, 100.0);

        let lang_acc = corpus
            .field_accuracy
            .iter()
            .find(|f| f.field == DiffField::Languages)
            .expect("languages accuracy");
        assert_eq!(lang_acc.effective_parity_pct, 100.0);

        assert!(
            corpus.intentional_deviations.iter().any(|d| d.kind
                == IntentionalDeviationKind::SubtitleLanguageExclusion
                && d.provenance.starts_with("RARR-28")
                && !d.rationale.is_empty()),
            "expected subtitle_language_exclusion deviations in {:?}",
            corpus.oracle_app
        );
    }

    let radarr_report = report
        .corpora
        .iter()
        .find(|c| c.oracle_app == OracleApp::Radarr)
        .expect("radarr report");
    assert!(radarr_report.intentional_deviations.iter().any(|d| d.kind
        == IntentionalDeviationKind::Uhd4kResolutionDetection
        && d.provenance.starts_with("RARR-28")));
    assert!(radarr_report.intentional_deviations.iter().any(|d| d.kind
        == IntentionalDeviationKind::BrDiskResolutionPreservation
        && d.provenance.starts_with("RARR-28")));

    let sonarr_report = report
        .corpora
        .iter()
        .find(|c| c.oracle_app == OracleApp::Sonarr)
        .expect("sonarr report");
    assert!(sonarr_report.intentional_deviations.iter().any(|d| d.kind
        == IntentionalDeviationKind::JapaneseAudioCodeDetection
        && d.provenance.starts_with("RARR-28")));

    let radarr =
        load_parse_corpus(&dir.join("radarr_parse_corpus.json")).expect("load radarr corpus");
    let radarr_lookup: HashMap<(&str, MediaKind), _> = radarr
        .cases
        .iter()
        .map(|c| ((c.raw_title.as_str(), c.media_kind), &c.expected))
        .collect();

    let dropped_4k_to_unknown = diff_corpus(&radarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(radarr_lookup[&(title, kind)], title);
        if title.contains(".4K.") {
            parsed.quality.resolution = Resolution::Unknown;
        }
        parsed
    });
    assert!(
        dropped_4k_to_unknown.intentional_deviations.is_empty(),
        "dropping standalone 4K to Unknown must never classify as intentional deviation: {:?}",
        dropped_4k_to_unknown.intentional_deviations
    );
    assert!(
        dropped_4k_to_unknown
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::Resolution && b.category == "Sd480->Unknown")
    );

    let dropped_real_audio_lang = diff_corpus(&radarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(radarr_lookup[&(title, kind)], title);
        if title.contains("ITA SUB ITA ENG") {
            parsed.languages.clear();
        }
        parsed
    });
    assert!(
        dropped_real_audio_lang.intentional_deviations.is_empty(),
        "dropping audio ITA alongside subtitle languages must never classify as subtitle exclusion: {:?}",
        dropped_real_audio_lang.intentional_deviations
    );
    assert!(
        dropped_real_audio_lang
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::Languages && b.category == "missing_languages")
    );

    let sonarr =
        load_parse_corpus(&dir.join("sonarr_parse_corpus.json")).expect("load sonarr corpus");
    let lookup: HashMap<(&str, MediaKind), _> = sonarr
        .cases
        .iter()
        .map(|c| ((c.raw_title.as_str(), c.media_kind), &c.expected))
        .collect();

    let fabricated_japanese = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(lookup[&(title, kind)], title);
        if title.contains("FRENCH.1080p") {
            parsed.languages.push("Japanese".to_owned());
        }
        parsed
    });
    assert!(
        fabricated_japanese.intentional_deviations.is_empty(),
        "fabricating Japanese without a jpn/jap/ja audio code must never classify as intentional deviation: {:?}",
        fabricated_japanese.intentional_deviations
    );
    assert!(
        fabricated_japanese
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::Languages && b.category == "wrong_languages")
    );

    let make_synthetic_case = |id: &str, raw_title: &str, expected_langs: &[&str]| {
        let mut case = sonarr.cases[0].clone();
        case.id = id.to_owned();
        case.raw_title = raw_title.to_owned();
        case.expected.languages = expected_langs.iter().map(|s| (*s).to_owned()).collect();
        case
    };
    let synthetic_fail_closed_fixture = rustarrr_oracle::schema::ParseCorpusFixture {
        provenance: sonarr.provenance.clone(),
        cases: vec![
            make_synthetic_case(
                "synthetic-eng-hyphen-subs-japanese",
                "Show.S01E01.1080p.Eng-Subs.Japanese.WEB-DL-GRP",
                &["Japanese"],
            ),
            make_synthetic_case(
                "synthetic-japanese-sub-hyphen-eng",
                "Show.S01E01.1080p.Japanese.Sub-Eng.WEB-DL-GRP",
                &["Japanese"],
            ),
            make_synthetic_case(
                "synthetic-bracket-sub-hyphen-eng-japanese",
                "Show.S01E01.1080p.[Sub-Eng.Japanese].WEB-DL-GRP",
                &["Japanese"],
            ),
            make_synthetic_case(
                "synthetic-jpn-subs-only",
                "Show.S01E01.1080p.JPN.Subs.WEB-DL-GRP",
                &[],
            ),
        ],
    };
    let synthetic_regressions = diff_corpus(&synthetic_fail_closed_fixture, 15, 3, |title, _| {
        let case = synthetic_fail_closed_fixture
            .cases
            .iter()
            .find(|c| c.raw_title == title)
            .expect("synthetic case");
        let mut parsed = oracle_to_parsed(&case.expected, title);
        parsed.languages = if case.expected.languages.is_empty() {
            vec!["Japanese".to_owned()]
        } else {
            Vec::new()
        };
        parsed
    });
    assert!(
        synthetic_regressions.intentional_deviations.is_empty(),
        "dropping genuine audio or fabricating Japanese from JPN.Subs must never classify as intentional deviation: {:?}",
        synthetic_regressions.intentional_deviations
    );
    assert_eq!(synthetic_regressions.regression_cases, 4);

    let dropped_explicit_tv = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(lookup[&(title, kind)], title);
        if title.to_ascii_lowercase().contains("hdtv") {
            parsed.quality.source = QualitySource::Unknown;
        }
        parsed
    });
    assert!(
        dropped_explicit_tv.intentional_deviations.is_empty(),
        "dropping explicit HDTV while preserving resolution must never classify as intentional deviation: {:?}",
        dropped_explicit_tv.intentional_deviations
    );
    assert!(
        dropped_explicit_tv
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::QualitySource && b.category == "Tv->Unknown"),
        "explicit HDTV dropped to Unknown must be reported as a regression"
    );

    let dropped_explicit_res = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(lookup[&(title, kind)], title);
        if title.to_ascii_lowercase().contains("1080p") {
            parsed.quality.resolution = Resolution::Unknown;
        }
        parsed
    });
    assert!(
        dropped_explicit_res.intentional_deviations.is_empty(),
        "dropping explicit 1080p while preserving source must never classify as intentional deviation: {:?}",
        dropped_explicit_res.intentional_deviations
    );
    assert!(
        dropped_explicit_res
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::Resolution && b.category == "Fhd1080->Unknown"),
        "explicit 1080p dropped to Unknown must be reported as a regression"
    );

    let truncated_pack_title = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = oracle_to_parsed(lookup[&(title, kind)], title);
        if title.contains("(Season 1-2)") {
            parsed.title = "白".to_owned();
            parsed.seasons = vec![1, 2];
            parsed.episodes.clear();
            parsed.release_type = rustarrr_domain::ReleaseType::SeasonPack;
        }
        parsed
    });
    assert!(
        truncated_pack_title
            .top_mismatches
            .iter()
            .any(|b| b.field == DiffField::Title && b.category == "title_mismatch"),
        "truncated multi-season title must be reported as a title regression"
    );

    let mut ordinal_cases: Vec<_> = sonarr
        .cases
        .iter()
        .filter(|c| {
            c.raw_title.contains("2nd Season - 12") || c.raw_title.contains("3rd Season - 12")
        })
        .cloned()
        .collect();
    assert_eq!(
        ordinal_cases.len(),
        3,
        "expected all 3 ordinal season dash fixtures in sonarr_parse_corpus.json"
    );
    let mut unicode_case = ordinal_cases[0].clone();
    unicode_case.id = "synthetic-unicode-ordinal-season".to_owned();
    unicode_case.raw_title = "[Group] 作品 2nd Season - 05 [1080p].mkv".to_owned();
    unicode_case.expected.title = "作品2nd Season".to_owned();
    unicode_case.expected.season = None;
    unicode_case.expected.episodes = Vec::new();
    unicode_case.expected.absolute_episodes = vec![5];
    unicode_case.expected.release_group = Some("Group".to_owned());
    unicode_case.expected.quality.source = QualitySource::Unknown;
    unicode_case.expected.quality.resolution = rustarrr_domain::Resolution::Fhd1080;
    ordinal_cases.push(unicode_case);

    let mut bracket_s2 = ordinal_cases[0].clone();
    bracket_s2.id = "synthetic-bracket-s2-dash".to_owned();
    bracket_s2.raw_title = "[Group] Show (S2 - 05 [1080p].mkv".to_owned();
    bracket_s2.expected.title = "Show".to_owned();
    bracket_s2.expected.season = None;
    bracket_s2.expected.episodes = Vec::new();
    bracket_s2.expected.absolute_episodes = vec![5];
    bracket_s2.expected.release_group = Some("Group".to_owned());
    bracket_s2.expected.quality.source = QualitySource::Unknown;
    bracket_s2.expected.quality.resolution = rustarrr_domain::Resolution::Fhd1080;
    ordinal_cases.push(bracket_s2);

    let ordinal_subset = rustarrr_oracle::schema::ParseCorpusFixture {
        provenance: sonarr.provenance.clone(),
        cases: ordinal_cases,
    };
    let ordinal_report = diff_corpus(&ordinal_subset, 15, 3, rustarrr_parse::parse_release);
    assert_eq!(
        ordinal_report.regression_cases, 0,
        "ordinal season dash fixtures must have zero regressions: {:?}",
        ordinal_report.top_mismatches
    );
    assert!(
        ordinal_report.intentional_deviations.iter().any(|b| {
            b.kind == rustarrr_oracle::diff::IntentionalDeviationKind::ExplicitSeasonDashEpisode
                && b.count >= 5
        }),
        "all 5 ordinal/named season dash fixtures must classify as ExplicitSeasonDashEpisode: {:?}",
        ordinal_report.intentional_deviations
    );
}
