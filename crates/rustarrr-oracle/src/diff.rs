use std::collections::BTreeMap;
use std::fmt::Write as _;

use rustarrr_domain::{MediaKind, ParsedRelease, Quality};
use serde::{Deserialize, Serialize};

use crate::schema::{OracleApp, OracleParseAnswer, ParseCorpusFixture};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffField {
    Title,
    Year,
    Season,
    Episodes,
    AbsoluteEpisodes,
    ReleaseType,
    QualitySource,
    Resolution,
    Revision,
    ReleaseGroup,
    Languages,
    Edition,
}

impl DiffField {
    pub const ALL: &[Self] = &[
        Self::Title,
        Self::Year,
        Self::Season,
        Self::Episodes,
        Self::AbsoluteEpisodes,
        Self::ReleaseType,
        Self::QualitySource,
        Self::Resolution,
        Self::Revision,
        Self::ReleaseGroup,
        Self::Languages,
        Self::Edition,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Title => "title",
            Self::Year => "year",
            Self::Season => "season",
            Self::Episodes => "episodes",
            Self::AbsoluteEpisodes => "absolute_episodes",
            Self::ReleaseType => "release_type",
            Self::QualitySource => "quality_source",
            Self::Resolution => "resolution",
            Self::Revision => "revision",
            Self::ReleaseGroup => "release_group",
            Self::Languages => "languages",
            Self::Edition => "edition",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldAccuracy {
    pub field: DiffField,
    pub matched: usize,
    pub total: usize,
    pub parity_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MismatchSample {
    pub case_id: String,
    pub raw_title: String,
    pub expected: String,
    pub actual: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MismatchBucket {
    pub category: String,
    pub field: DiffField,
    pub count: usize,
    pub samples: Vec<MismatchSample>,
}

pub const UNSUPPORTED_ORACLE_R1_FIELDS: &[&str] =
    &["video_codec", "hdr", "audio_codec", "audio_channels"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorpusDiffReport {
    pub oracle_app: OracleApp,
    pub oracle_version: String,
    pub total_cases: usize,
    pub exact_matches: usize,
    pub parity_pct: f64,
    pub unsupported_oracle_fields: Vec<String>,
    pub field_accuracy: Vec<FieldAccuracy>,
    pub top_mismatches: Vec<MismatchBucket>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinedDiffReport {
    pub total_cases: usize,
    pub exact_matches: usize,
    pub parity_pct: f64,
    pub corpora: Vec<CorpusDiffReport>,
}

pub fn diff_corpus<F>(
    fixture: &ParseCorpusFixture,
    max_buckets: usize,
    samples_per_bucket: usize,
    mut parse_fn: F,
) -> CorpusDiffReport
where
    F: FnMut(&str, MediaKind) -> ParsedRelease,
{
    let mut field_matches: BTreeMap<DiffField, usize> =
        DiffField::ALL.iter().map(|&f| (f, 0)).collect();
    let mut buckets: BTreeMap<(DiffField, String), MismatchBucket> = BTreeMap::new();

    let total_cases = fixture.cases.len();
    let mut exact_matches = 0usize;

    for case in &fixture.cases {
        let actual = parse_fn(&case.raw_title, case.media_kind);
        let diffs = compare_fields(&case.expected, &actual);

        if diffs.is_empty() {
            exact_matches += 1;
        }

        for &field in DiffField::ALL {
            if !diffs.iter().any(|d| d.field == field) {
                *field_matches.entry(field).or_default() += 1;
            }
        }

        for diff in diffs {
            let key = (diff.field, diff.category.clone());
            let bucket = buckets.entry(key).or_insert_with(|| MismatchBucket {
                category: diff.category,
                field: diff.field,
                count: 0,
                samples: Vec::new(),
            });
            bucket.count += 1;
            if bucket.samples.len() < samples_per_bucket {
                bucket.samples.push(MismatchSample {
                    case_id: case.id.clone(),
                    raw_title: case.raw_title.clone(),
                    expected: diff.expected,
                    actual: diff.actual,
                });
            }
        }
    }

    let field_accuracy = DiffField::ALL
        .iter()
        .map(|&field| {
            let matched = field_matches.get(&field).copied().unwrap_or(0);
            FieldAccuracy {
                field,
                matched,
                total: total_cases,
                parity_pct: pct(matched, total_cases),
            }
        })
        .collect();

    let mut top_mismatches: Vec<MismatchBucket> = buckets.into_values().collect();
    top_mismatches.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.field.cmp(&b.field))
            .then_with(|| a.category.cmp(&b.category))
    });
    top_mismatches.truncate(max_buckets);

    CorpusDiffReport {
        oracle_app: fixture.provenance.oracle_app,
        oracle_version: fixture.provenance.oracle_version.clone(),
        total_cases,
        exact_matches,
        parity_pct: pct(exact_matches, total_cases),
        unsupported_oracle_fields: UNSUPPORTED_ORACLE_R1_FIELDS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        field_accuracy,
        top_mismatches,
    }
}

pub fn combine_reports(corpora: Vec<CorpusDiffReport>) -> CombinedDiffReport {
    let total_cases: usize = corpora.iter().map(|c| c.total_cases).sum();
    let exact_matches: usize = corpora.iter().map(|c| c.exact_matches).sum();
    CombinedDiffReport {
        total_cases,
        exact_matches,
        parity_pct: pct(exact_matches, total_cases),
        corpora,
    }
}

pub fn format_human_summary(report: &CombinedDiffReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Oracle Parity Summary: {}/{} exact matches ({:.2}%)",
        report.exact_matches, report.total_cases, report.parity_pct
    );

    for corpus in &report.corpora {
        let _ = writeln!(
            out,
            "\n[{:?} {}] {}/{} exact ({:.2}%)",
            corpus.oracle_app,
            corpus.oracle_version,
            corpus.exact_matches,
            corpus.total_cases,
            corpus.parity_pct
        );
        if !corpus.unsupported_oracle_fields.is_empty() {
            let _ = writeln!(
                out,
                "  Oracle API does not expose R1 fields: {}",
                corpus.unsupported_oracle_fields.join(", ")
            );
        }
        let _ = writeln!(out, "  Per-field accuracy:");
        for fa in &corpus.field_accuracy {
            let _ = writeln!(
                out,
                "    {:18} {:4}/{:<4} ({:6.2}%)",
                fa.field.as_str(),
                fa.matched,
                fa.total,
                fa.parity_pct
            );
        }
        if !corpus.top_mismatches.is_empty() {
            let _ = writeln!(out, "  Top mismatch buckets:");
            for bucket in &corpus.top_mismatches {
                let _ = writeln!(
                    out,
                    "    {:4}x [{}] {}",
                    bucket.count,
                    bucket.field.as_str(),
                    bucket.category
                );
                for sample in &bucket.samples {
                    let _ = writeln!(
                        out,
                        "          {} | expected={} actual={} | {}",
                        sample.case_id, sample.expected, sample.actual, sample.raw_title
                    );
                }
            }
        }
    }

    out
}

struct FieldDiff {
    field: DiffField,
    category: String,
    expected: String,
    actual: String,
}

fn compare_fields(expected: &OracleParseAnswer, actual: &ParsedRelease) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();

    if !eq_ci_trimmed(&expected.title, &actual.title) {
        let category = if actual.title.trim().is_empty() && !expected.title.trim().is_empty() {
            "missing_title".to_owned()
        } else if expected.title.trim().is_empty() && !actual.title.trim().is_empty() {
            "unexpected_title".to_owned()
        } else {
            "title_mismatch".to_owned()
        };
        diffs.push(FieldDiff {
            field: DiffField::Title,
            category,
            expected: expected.title.clone(),
            actual: actual.title.clone(),
        });
    }

    if expected.year != actual.year {
        let category = match (expected.year, actual.year) {
            (Some(_), None) => "missing_year",
            (None, Some(_)) => "unexpected_year",
            _ => "wrong_year",
        };
        diffs.push(FieldDiff {
            field: DiffField::Year,
            category: category.to_owned(),
            expected: fmt_opt(expected.year),
            actual: fmt_opt(actual.year),
        });
    }

    if expected.season != actual.season {
        let category = match (expected.season, actual.season) {
            (Some(_), None) => "missing_season",
            (None, Some(_)) => "unexpected_season",
            _ => "wrong_season",
        };
        diffs.push(FieldDiff {
            field: DiffField::Season,
            category: category.to_owned(),
            expected: fmt_opt(expected.season),
            actual: fmt_opt(actual.season),
        });
    }

    let exp_eps = sorted_u32(&expected.episodes);
    let act_eps = sorted_u32(&actual.episodes);
    if exp_eps != act_eps {
        let category = match (exp_eps.is_empty(), act_eps.is_empty()) {
            (false, true) => "missing_episodes",
            (true, false) => "unexpected_episodes",
            _ => "wrong_episodes",
        };
        diffs.push(FieldDiff {
            field: DiffField::Episodes,
            category: category.to_owned(),
            expected: format!("{exp_eps:?}"),
            actual: format!("{act_eps:?}"),
        });
    }

    let exp_abs = sorted_u32(&expected.absolute_episodes);
    let act_abs = sorted_u32(&actual.absolute_episodes);
    if exp_abs != act_abs {
        let category = match (exp_abs.is_empty(), act_abs.is_empty()) {
            (false, true) => "missing_absolute_episodes",
            (true, false) => "unexpected_absolute_episodes",
            _ => "wrong_absolute_episodes",
        };
        diffs.push(FieldDiff {
            field: DiffField::AbsoluteEpisodes,
            category: category.to_owned(),
            expected: format!("{exp_abs:?}"),
            actual: format!("{act_abs:?}"),
        });
    }

    if expected.release_type != actual.release_type {
        diffs.push(FieldDiff {
            field: DiffField::ReleaseType,
            category: format!("{:?}->{:?}", expected.release_type, actual.release_type),
            expected: format!("{:?}", expected.release_type),
            actual: format!("{:?}", actual.release_type),
        });
    }

    if expected.quality.source != actual.quality.source {
        diffs.push(FieldDiff {
            field: DiffField::QualitySource,
            category: format!("{:?}->{:?}", expected.quality.source, actual.quality.source),
            expected: format!("{:?}", expected.quality.source),
            actual: format!("{:?}", actual.quality.source),
        });
    }

    if expected.quality.resolution != actual.quality.resolution {
        diffs.push(FieldDiff {
            field: DiffField::Resolution,
            category: format!(
                "{:?}->{:?}",
                expected.quality.resolution, actual.quality.resolution
            ),
            expected: format!("{:?}", expected.quality.resolution),
            actual: format!("{:?}", actual.quality.resolution),
        });
    }

    if !revisions_equal(&expected.quality, &actual.quality) {
        let exp_rev = fmt_revision(&expected.quality);
        let act_rev = fmt_revision(&actual.quality);
        diffs.push(FieldDiff {
            field: DiffField::Revision,
            category: format!("{exp_rev}->{act_rev}"),
            expected: exp_rev,
            actual: act_rev,
        });
    }

    if !opt_eq_ci_trimmed(
        expected.release_group.as_deref(),
        actual.release_group.as_deref(),
    ) {
        let category = match (&expected.release_group, &actual.release_group) {
            (Some(_), None) => "missing_release_group",
            (None, Some(_)) => "unexpected_release_group",
            _ => "wrong_release_group",
        };
        diffs.push(FieldDiff {
            field: DiffField::ReleaseGroup,
            category: category.to_owned(),
            expected: fmt_opt_str(expected.release_group.as_deref()),
            actual: fmt_opt_str(actual.release_group.as_deref()),
        });
    }

    let exp_langs = normalize_languages(&expected.languages);
    let act_langs = normalize_languages(&actual.languages);
    if exp_langs != act_langs {
        let category = match (exp_langs.is_empty(), act_langs.is_empty()) {
            (false, true) => "missing_languages",
            (true, false) => "unexpected_languages",
            _ => "wrong_languages",
        };
        diffs.push(FieldDiff {
            field: DiffField::Languages,
            category: category.to_owned(),
            expected: format!("{exp_langs:?}"),
            actual: format!("{act_langs:?}"),
        });
    }

    if !opt_eq_ci_trimmed(expected.edition.as_deref(), actual.edition.as_deref()) {
        let category = match (&expected.edition, &actual.edition) {
            (Some(_), None) => "missing_edition",
            (None, Some(_)) => "unexpected_edition",
            _ => "wrong_edition",
        };
        diffs.push(FieldDiff {
            field: DiffField::Edition,
            category: category.to_owned(),
            expected: fmt_opt_str(expected.edition.as_deref()),
            actual: fmt_opt_str(actual.edition.as_deref()),
        });
    }

    diffs
}

fn eq_ci_trimmed(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn opt_eq_ci_trimmed(a: Option<&str>, b: Option<&str>) -> bool {
    fn norm(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }
    match (norm(a), norm(b)) {
        (None, None) => true,
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    }
}

fn sorted_u32(items: &[u32]) -> Vec<u32> {
    let mut out = items.to_vec();
    out.sort_unstable();
    out.dedup();
    out
}

fn normalize_languages(langs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = langs
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "unknown")
        .collect();
    out.sort();
    out.dedup();
    out
}

fn revisions_equal(a: &Quality, b: &Quality) -> bool {
    a.proper == b.proper && a.repack == b.repack && a.real == b.real
}

fn fmt_revision(q: &Quality) -> String {
    format!("p={},r={},real={}", q.proper, q.repack, q.real)
}

fn fmt_opt<T: std::fmt::Display>(v: Option<T>) -> String {
    match v {
        Some(x) => x.to_string(),
        None => "none".to_owned(),
    }
}

fn fmt_opt_str(v: Option<&str>) -> String {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("none")
        .to_owned()
}

fn pct(matched: usize, total: usize) -> f64 {
    if total == 0 {
        100.0
    } else {
        ((matched as f64) * 10000.0 / (total as f64)).round() / 100.0
    }
}
