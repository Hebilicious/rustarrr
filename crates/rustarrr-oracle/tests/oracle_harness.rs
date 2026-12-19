use std::collections::HashMap;

use rustarrr_domain::{MediaKind, QualitySource};
use rustarrr_oracle::diff::{DiffField, combine_reports, diff_corpus, format_human_summary};
use rustarrr_oracle::privacy;
use rustarrr_oracle::schema::{CaseOrigin, OracleApp};
use rustarrr_oracle::{
    default_fixtures_dir, load_parse_corpus, load_policy_fixtures, run_offline_diff,
};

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
    assert!(policy.scoring_cases.iter().any(|c| c.expected_accepted));
    assert!(policy.scoring_cases.iter().any(|c| !c.expected_accepted));
}

#[test]
fn privacy_scanner_rejects_private_ips_domains_paths_and_secrets() {
    let secret = "super-secret-token-value";
    let samples = [
        ("private_ipv4", "host 192.168.1.42"),
        ("private_ipv4", "host 10.24.0.8"),
        ("private_ipv4", "host 172.16.4.1"),
        ("private_ipv4", "tailscale 100.88.12.3"),
        ("tailnet_domain", "radarr.example-tailnet.ts.net"),
        ("local_domain", "nas.local"),
        ("cluster_svc", "sonarr.media.svc"),
        ("https_url", "https://indexer.example.org/api"),
        ("linux_home_path", "/home/alice/downloads"),
        ("media_path", "/media/movies/Film (2024)"),
        ("api_key_header", "X-Api-Key: abcdef"),
        (
            "runtime_secret_or_host",
            "embedded super-secret-token-value",
        ),
    ];

    for (expected_rule, input) in samples {
        let violations = privacy::scan_text(input, &[secret]);
        assert!(
            violations.iter().any(|v| v.rule == expected_rule),
            "expected rule {expected_rule} for {input:?}, got {violations:?}"
        );
        for v in &violations {
            assert!(
                !v.snippet.contains(secret),
                "violation snippet leaked secret literal"
            );
        }
    }

    let clean = "Dune.Part.Two.2024.IMAX.2160p.UHD.BluRay.Remux.HDR.DV.TrueHD.7.1.Atmos-FraMeSToR";
    assert!(privacy::scan_text(clean, &[secret]).is_empty());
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
        lookup[&(title, kind)].to_parsed_release(title)
    });
    let sonarr_self = diff_corpus(&sonarr, 15, 3, |title, kind| {
        lookup[&(title, kind)].to_parsed_release(title)
    });
    let combined_self = combine_reports(vec![radarr_self, sonarr_self]);

    assert_eq!(combined_self.exact_matches, combined_self.total_cases);
    assert_eq!(combined_self.parity_pct, 100.0);
    for corpus in &combined_self.corpora {
        assert!(corpus.top_mismatches.is_empty());
        assert!(corpus.field_accuracy.iter().all(|f| f.parity_pct == 100.0));
    }

    let degraded = diff_corpus(&sonarr, 15, 3, |title, kind| {
        let mut parsed = lookup[&(title, kind)].to_parsed_release(title);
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
fn offline_diff_against_stub_parser_is_deterministic_baseline() {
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
        assert!(!corpus.top_mismatches.is_empty());
    }
}
