use std::collections::BTreeMap;
use std::fmt::Write as _;

use rustarrr_domain::{MediaKind, ParsedRelease, Quality, QualitySource, ReleaseType, Resolution};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentionalDeviationKind {
    HonestUnknownSource,
    HonestUnknownResolution,
    MultiSeasonPackClassification,
    Uhd4kResolutionDetection,
    BrDiskResolutionPreservation,
    SubtitleLanguageExclusion,
    JapaneseAudioCodeDetection,
    ExplicitSeasonDashEpisode,
}

impl IntentionalDeviationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HonestUnknownSource => "honest_unknown_source",
            Self::HonestUnknownResolution => "honest_unknown_resolution",
            Self::MultiSeasonPackClassification => "multi_season_pack_classification",
            Self::Uhd4kResolutionDetection => "uhd_4k_resolution_detection",
            Self::BrDiskResolutionPreservation => "br_disk_resolution_preservation",
            Self::SubtitleLanguageExclusion => "subtitle_language_exclusion",
            Self::JapaneseAudioCodeDetection => "japanese_audio_code_detection",
            Self::ExplicitSeasonDashEpisode => "explicit_season_dash_episode",
        }
    }

    pub fn rationale(self) -> &'static str {
        match self {
            Self::HonestUnknownSource => {
                "Resolution-only releases without a source token emit QualitySource::Unknown instead of legacy *arr fabricated QualitySource::Tv (HDTV)."
            }
            Self::HonestUnknownResolution => {
                "Bare source-only releases without a resolution token emit Resolution::Unknown instead of legacy *arr fabricated Sd480/Hd720."
            }
            Self::MultiSeasonPackClassification => {
                "Multi-season pack titles classify as ReleaseType::SeasonPack with populated seasons instead of legacy Sonarr SingleEpisode."
            }
            Self::Uhd4kResolutionDetection => {
                "Standalone 4K/UHD tokens without an explicit numeric resolution emit Resolution::Uhd2160 instead of legacy *arr fabricated lower resolution."
            }
            Self::BrDiskResolutionPreservation => {
                "Movie BR-DISK releases preserve their explicit resolution (such as 2160p UHD) instead of legacy Radarr hardcoded Fhd1080."
            }
            Self::SubtitleLanguageExclusion => {
                "Subtitle-only language tags (such as Eng-Subs, RUS SUB, Japanese Sub, or SUB ITA ENG) are excluded from audio languages instead of legacy *arr misclassification."
            }
            Self::JapaneseAudioCodeDetection => {
                "Delimited Japanese audio codes (jpn/jap/ja) outside subtitle tags emit Japanese instead of legacy *arr omission."
            }
            Self::ExplicitSeasonDashEpisode => {
                "Explicit ordinal or named season markers before anime dash episodes (such as '2nd Season - 13' or 'S2 - 04') emit seasonal coordinates with a clean title instead of legacy Sonarr absolute numbering."
            }
        }
    }

    pub fn provenance(self) -> &'static str {
        match self {
            Self::HonestUnknownSource
            | Self::HonestUnknownResolution
            | Self::MultiSeasonPackClassification => {
                "RARR-25: shift-left outcome-based honest parsing"
            }
            Self::Uhd4kResolutionDetection
            | Self::BrDiskResolutionPreservation
            | Self::SubtitleLanguageExclusion
            | Self::JapaneseAudioCodeDetection => {
                "RARR-28: 4K/UHD resolution, movie BR-DISK resolution preservation, and audio/subtitle language separation"
            }
            Self::ExplicitSeasonDashEpisode => {
                "RARR-46: explicit ordinal/named anime season extraction before dash episodes"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldAccuracy {
    pub field: DiffField,
    pub matched: usize,
    #[serde(default)]
    pub intentional_deviations: usize,
    pub total: usize,
    pub parity_pct: f64,
    pub effective_parity_pct: f64,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentionalDeviationBucket {
    pub kind: IntentionalDeviationKind,
    pub field: DiffField,
    pub rationale: String,
    pub provenance: String,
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
    pub intentional_deviation_cases: usize,
    pub effective_parity_pct: f64,
    pub regression_cases: usize,
    pub unsupported_oracle_fields: Vec<String>,
    pub field_accuracy: Vec<FieldAccuracy>,
    pub intentional_deviations: Vec<IntentionalDeviationBucket>,
    pub top_mismatches: Vec<MismatchBucket>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombinedDiffReport {
    pub total_cases: usize,
    pub exact_matches: usize,
    pub parity_pct: f64,
    pub intentional_deviation_cases: usize,
    pub effective_parity_pct: f64,
    pub regression_cases: usize,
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
    let mut field_intentional: BTreeMap<DiffField, usize> =
        DiffField::ALL.iter().map(|&f| (f, 0)).collect();
    let mut buckets: BTreeMap<(DiffField, String), MismatchBucket> = BTreeMap::new();
    let mut deviation_buckets: BTreeMap<
        (IntentionalDeviationKind, DiffField),
        IntentionalDeviationBucket,
    > = BTreeMap::new();

    let total_cases = fixture.cases.len();
    let mut exact_matches = 0usize;
    let mut intentional_deviation_cases = 0usize;
    let mut regression_cases = 0usize;

    for case in &fixture.cases {
        let actual = parse_fn(&case.raw_title, case.media_kind);
        let diffs = compare_fields(&case.raw_title, &case.expected, &actual);

        if diffs.is_empty() {
            exact_matches += 1;
        } else if diffs.iter().all(|d| d.intentional_deviation.is_some()) {
            intentional_deviation_cases += 1;
        } else {
            regression_cases += 1;
        }

        for &field in DiffField::ALL {
            let mut saw_diff = false;
            let mut saw_regression = false;
            for d in diffs.iter().filter(|d| d.field == field) {
                saw_diff = true;
                if d.intentional_deviation.is_none() {
                    saw_regression = true;
                }
            }
            if !saw_diff {
                *field_matches.entry(field).or_default() += 1;
            } else if !saw_regression {
                *field_intentional.entry(field).or_default() += 1;
            }
        }

        for diff in diffs {
            let sample = MismatchSample {
                case_id: case.id.clone(),
                raw_title: case.raw_title.clone(),
                expected: diff.expected,
                actual: diff.actual,
            };
            if let Some(kind) = diff.intentional_deviation {
                let bucket = deviation_buckets
                    .entry((kind, diff.field))
                    .or_insert_with(|| IntentionalDeviationBucket {
                        kind,
                        field: diff.field,
                        rationale: kind.rationale().to_owned(),
                        provenance: kind.provenance().to_owned(),
                        count: 0,
                        samples: Vec::new(),
                    });
                bucket.count += 1;
                if bucket.samples.len() < samples_per_bucket {
                    bucket.samples.push(sample);
                }
            } else {
                let key = (diff.field, diff.category.clone());
                let bucket = buckets.entry(key).or_insert_with(|| MismatchBucket {
                    category: diff.category,
                    field: diff.field,
                    count: 0,
                    samples: Vec::new(),
                });
                bucket.count += 1;
                if bucket.samples.len() < samples_per_bucket {
                    bucket.samples.push(sample);
                }
            }
        }
    }

    let field_accuracy = DiffField::ALL
        .iter()
        .map(|&field| {
            let matched = field_matches.get(&field).copied().unwrap_or(0);
            let intentional = field_intentional.get(&field).copied().unwrap_or(0);
            FieldAccuracy {
                field,
                matched,
                intentional_deviations: intentional,
                total: total_cases,
                parity_pct: pct(matched, total_cases),
                effective_parity_pct: pct(matched + intentional, total_cases),
            }
        })
        .collect();

    let mut intentional_deviations: Vec<IntentionalDeviationBucket> =
        deviation_buckets.into_values().collect();
    intentional_deviations.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.field.cmp(&b.field))
    });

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
        intentional_deviation_cases,
        effective_parity_pct: pct(exact_matches + intentional_deviation_cases, total_cases),
        regression_cases,
        unsupported_oracle_fields: UNSUPPORTED_ORACLE_R1_FIELDS
            .iter()
            .map(|s| (*s).to_owned())
            .collect(),
        field_accuracy,
        intentional_deviations,
        top_mismatches,
    }
}

pub fn combine_reports(corpora: Vec<CorpusDiffReport>) -> CombinedDiffReport {
    let total_cases: usize = corpora.iter().map(|c| c.total_cases).sum();
    let exact_matches: usize = corpora.iter().map(|c| c.exact_matches).sum();
    let intentional_deviation_cases: usize =
        corpora.iter().map(|c| c.intentional_deviation_cases).sum();
    let regression_cases: usize = corpora.iter().map(|c| c.regression_cases).sum();
    CombinedDiffReport {
        total_cases,
        exact_matches,
        parity_pct: pct(exact_matches, total_cases),
        intentional_deviation_cases,
        effective_parity_pct: pct(exact_matches + intentional_deviation_cases, total_cases),
        regression_cases,
        corpora,
    }
}

pub fn format_human_summary(report: &CombinedDiffReport) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Oracle Parity Summary: {}/{} exact matches ({:.2}%), {} intentional deviations -> {:.2}% effective, {} regressions",
        report.exact_matches,
        report.total_cases,
        report.parity_pct,
        report.intentional_deviation_cases,
        report.effective_parity_pct,
        report.regression_cases
    );

    for corpus in &report.corpora {
        let _ = writeln!(
            out,
            "\n[{:?} {}] {}/{} exact ({:.2}%), {} intentional deviations -> {:.2}% effective, {} regressions",
            corpus.oracle_app,
            corpus.oracle_version,
            corpus.exact_matches,
            corpus.total_cases,
            corpus.parity_pct,
            corpus.intentional_deviation_cases,
            corpus.effective_parity_pct,
            corpus.regression_cases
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
            if fa.intentional_deviations > 0 {
                let _ = writeln!(
                    out,
                    "    {:18} {:4}/{:<4} ({:6.2}%, +{} intentional -> {:6.2}%)",
                    fa.field.as_str(),
                    fa.matched,
                    fa.total,
                    fa.parity_pct,
                    fa.intentional_deviations,
                    fa.effective_parity_pct
                );
            } else {
                let _ = writeln!(
                    out,
                    "    {:18} {:4}/{:<4} ({:6.2}%)",
                    fa.field.as_str(),
                    fa.matched,
                    fa.total,
                    fa.parity_pct
                );
            }
        }
        if !corpus.intentional_deviations.is_empty() {
            let _ = writeln!(out, "  Intentional outcome-based deviations:");
            for bucket in &corpus.intentional_deviations {
                let _ = writeln!(
                    out,
                    "    {:4}x [{}] {} ({})",
                    bucket.count,
                    bucket.field.as_str(),
                    bucket.kind.as_str(),
                    bucket.provenance
                );
                let _ = writeln!(out, "          rationale: {}", bucket.rationale);
                for sample in &bucket.samples {
                    let _ = writeln!(
                        out,
                        "          {} | legacy_oracle={} rustarrr={} | {}",
                        sample.case_id, sample.expected, sample.actual, sample.raw_title
                    );
                }
            }
        }
        if !corpus.top_mismatches.is_empty() {
            let _ = writeln!(out, "  Regression mismatch buckets:");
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
    intentional_deviation: Option<IntentionalDeviationKind>,
}

fn compare_fields(
    raw_title: &str,
    expected: &OracleParseAnswer,
    actual: &ParsedRelease,
) -> Vec<FieldDiff> {
    let mut diffs = Vec::new();
    let multi_season_range = detect_multi_season_range_in_title(raw_title);
    let is_multi_season_pack_deviation = multi_season_range.is_some_and(|(start, end)| {
        actual.release_type == ReleaseType::SeasonPack
            && expected.release_type != ReleaseType::SeasonPack
            && actual.seasons.len() == usize::try_from(end - start + 1).unwrap_or(0)
            && actual.seasons.iter().copied().eq(start..=end)
    });
    let explicit_season_dash = detect_explicit_season_dash_in_title(raw_title);
    let is_explicit_season_dash_deviation = explicit_season_dash.is_some_and(|season| {
        expected.season.is_none()
            && expected.episodes.is_empty()
            && !expected.absolute_episodes.is_empty()
            && actual.season == Some(season)
            && actual.absolute_episodes.is_empty()
            && sorted_u32(&actual.episodes) == sorted_u32(&expected.absolute_episodes)
            && (eq_ci_trimmed(&expected.title, &actual.title)
                || strip_trailing_explicit_season_marker(&expected.title)
                    .is_some_and(|stripped| eq_ci_trimmed(stripped, &actual.title)))
    });

    if !eq_ci_trimmed(&expected.title, &actual.title) {
        let category = if actual.title.trim().is_empty() && !expected.title.trim().is_empty() {
            "missing_title".to_owned()
        } else if expected.title.trim().is_empty() && !actual.title.trim().is_empty() {
            "unexpected_title".to_owned()
        } else {
            "title_mismatch".to_owned()
        };
        let intentional_deviation = if is_multi_season_pack_deviation
            && strip_trailing_legacy_season_fragment(&expected.title)
                .is_some_and(|stripped| eq_ci_trimmed(stripped, &actual.title))
        {
            Some(IntentionalDeviationKind::MultiSeasonPackClassification)
        } else if is_explicit_season_dash_deviation {
            Some(IntentionalDeviationKind::ExplicitSeasonDashEpisode)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::Title,
            category,
            expected: expected.title.clone(),
            actual: actual.title.clone(),
            intentional_deviation,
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
            intentional_deviation: None,
        });
    }

    if expected.season != actual.season {
        let category = match (expected.season, actual.season) {
            (Some(_), None) => "missing_season",
            (None, Some(_)) => "unexpected_season",
            _ => "wrong_season",
        };
        let intentional_deviation = if is_explicit_season_dash_deviation {
            Some(IntentionalDeviationKind::ExplicitSeasonDashEpisode)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::Season,
            category: category.to_owned(),
            expected: fmt_opt(expected.season),
            actual: fmt_opt(actual.season),
            intentional_deviation,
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
        let intentional_deviation = if is_multi_season_pack_deviation
            && act_eps.is_empty()
            && multi_season_range.is_some_and(|(_, end)| exp_eps == [end])
        {
            Some(IntentionalDeviationKind::MultiSeasonPackClassification)
        } else if is_explicit_season_dash_deviation {
            Some(IntentionalDeviationKind::ExplicitSeasonDashEpisode)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::Episodes,
            category: category.to_owned(),
            expected: format!("{exp_eps:?}"),
            actual: format!("{act_eps:?}"),
            intentional_deviation,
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
        let intentional_deviation = if is_explicit_season_dash_deviation {
            Some(IntentionalDeviationKind::ExplicitSeasonDashEpisode)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::AbsoluteEpisodes,
            category: category.to_owned(),
            expected: format!("{exp_abs:?}"),
            actual: format!("{act_abs:?}"),
            intentional_deviation,
        });
    }

    if expected.release_type != actual.release_type {
        let intentional_deviation = if is_multi_season_pack_deviation {
            Some(IntentionalDeviationKind::MultiSeasonPackClassification)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::ReleaseType,
            category: format!("{:?}->{:?}", expected.release_type, actual.release_type),
            expected: format!("{:?}", expected.release_type),
            actual: format!("{:?}", actual.release_type),
            intentional_deviation,
        });
    }

    if expected.quality.source != actual.quality.source {
        let intentional_deviation = if expected.quality.source == QualitySource::Tv
            && actual.quality.source == QualitySource::Unknown
            && actual.quality.resolution != Resolution::Unknown
            && !has_explicit_tv_source_token(raw_title)
        {
            Some(IntentionalDeviationKind::HonestUnknownSource)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::QualitySource,
            category: format!("{:?}->{:?}", expected.quality.source, actual.quality.source),
            expected: format!("{:?}", expected.quality.source),
            actual: format!("{:?}", actual.quality.source),
            intentional_deviation,
        });
    }

    if expected.quality.resolution != actual.quality.resolution {
        let intentional_deviation = if actual.quality.resolution == Resolution::Unknown
            && expected.quality.resolution != Resolution::Unknown
            && actual.quality.source != QualitySource::Unknown
            && !has_explicit_resolution_token(raw_title)
        {
            Some(IntentionalDeviationKind::HonestUnknownResolution)
        } else if expected.quality.source == QualitySource::BrDisk
            && actual.quality.source == QualitySource::BrDisk
            && expected.quality.resolution == Resolution::Fhd1080
            && actual.quality.resolution == Resolution::Uhd2160
            && (has_explicit_2160_token(raw_title)
                || (!has_explicit_numeric_resolution_token(raw_title)
                    && has_standalone_4k_uhd_token(raw_title)))
        {
            Some(IntentionalDeviationKind::BrDiskResolutionPreservation)
        } else if actual.quality.resolution == Resolution::Uhd2160
            && expected.quality.resolution != Resolution::Uhd2160
            && !has_explicit_numeric_resolution_token(raw_title)
            && has_standalone_4k_uhd_token(raw_title)
        {
            Some(IntentionalDeviationKind::Uhd4kResolutionDetection)
        } else {
            None
        };
        diffs.push(FieldDiff {
            field: DiffField::Resolution,
            category: format!(
                "{:?}->{:?}",
                expected.quality.resolution, actual.quality.resolution
            ),
            expected: format!("{:?}", expected.quality.resolution),
            actual: format!("{:?}", actual.quality.resolution),
            intentional_deviation,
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
            intentional_deviation: None,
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
            intentional_deviation: None,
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
        let intentional_deviation = classify_language_deviation(raw_title, &exp_langs, &act_langs);
        diffs.push(FieldDiff {
            field: DiffField::Languages,
            category: category.to_owned(),
            expected: format!("{exp_langs:?}"),
            actual: format!("{act_langs:?}"),
            intentional_deviation,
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
            intentional_deviation: None,
        });
    }

    diffs
}

fn has_explicit_tv_source_token(raw_title: &str) -> bool {
    raw_title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(
                tok.to_ascii_lowercase().as_str(),
                "hdtv" | "pdtv" | "sdtv" | "dsr" | "tvrip" | "hdtvrip"
            )
        })
}

fn has_explicit_numeric_resolution_token(raw_title: &str) -> bool {
    raw_title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(
                tok.to_ascii_lowercase().as_str(),
                "2160p"
                    | "3840x2160"
                    | "1080p"
                    | "1080i"
                    | "1920x1080"
                    | "720p"
                    | "1280x720"
                    | "576p"
                    | "576i"
                    | "480p"
                    | "480i"
                    | "640x480"
            )
        })
}

fn has_explicit_2160_token(raw_title: &str) -> bool {
    raw_title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| matches!(tok.to_ascii_lowercase().as_str(), "2160p" | "3840x2160"))
}

fn has_standalone_4k_uhd_token(raw_title: &str) -> bool {
    raw_title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| matches!(tok.to_ascii_lowercase().as_str(), "4k" | "uhd"))
}

fn has_explicit_resolution_token(raw_title: &str) -> bool {
    has_explicit_numeric_resolution_token(raw_title) || has_standalone_4k_uhd_token(raw_title)
}

fn classify_language_deviation(
    raw_title: &str,
    exp_langs: &[String],
    act_langs: &[String],
) -> Option<IntentionalDeviationKind> {
    let scan = scan_title_language_positions(raw_title);

    let act_is_strict_subset =
        act_langs.len() < exp_langs.len() && act_langs.iter().all(|l| exp_langs.contains(l));
    if act_is_strict_subset {
        let all_removed_are_subtitle_only = exp_langs
            .iter()
            .filter(|l| !act_langs.contains(l))
            .all(|l| {
                scan.subtitle_langs.contains(l.as_str()) && !scan.audio_langs.contains(l.as_str())
            });
        if all_removed_are_subtitle_only {
            return Some(IntentionalDeviationKind::SubtitleLanguageExclusion);
        }
    }

    let added_only_japanese = act_langs.len() == exp_langs.len() + 1
        && exp_langs.iter().all(|l| act_langs.contains(l))
        && act_langs.iter().any(|l| l == "japanese")
        && !exp_langs.iter().any(|l| l == "japanese");
    if added_only_japanese && scan.has_audio_japanese_code {
        return Some(IntentionalDeviationKind::JapaneseAudioCodeDetection);
    }

    None
}

struct LanguagePositionScan {
    audio_langs: std::collections::BTreeSet<&'static str>,
    subtitle_langs: std::collections::BTreeSet<&'static str>,
    has_audio_japanese_code: bool,
}

fn scan_title_language_positions(raw_title: &str) -> LanguagePositionScan {
    let bytes = raw_title.as_bytes();
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx].is_ascii_alphanumeric() {
            let start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_alphanumeric() {
                idx += 1;
            }
            spans.push((start, idx, raw_title[start..idx].to_ascii_lowercase()));
        } else {
            idx += 1;
        }
    }

    let is_sub_word = |tok: &str| {
        matches!(
            tok,
            "sub"
                | "subs"
                | "subtitle"
                | "subtitles"
                | "subbed"
                | "softsub"
                | "softsubs"
                | "hardsub"
                | "hardsubs"
        )
    };
    let is_inline = |sep: &str| {
        !sep.is_empty()
            && !sep.contains(" - ")
            && !sep.contains(".-.")
            && sep
                .chars()
                .all(|c| matches!(c, ' ' | '.' | '_' | '-' | '/' | '+' | '&'))
    };

    let mut is_sub_tok = vec![false; spans.len()];
    for i in 0..spans.len() {
        let tok = spans[i].2.as_str();
        if !is_sub_word(tok) {
            continue;
        }
        let prev_sep = i.checked_sub(1).map(|p| &raw_title[spans[p].1..spans[i].0]);
        let next_sep = (i + 1 < spans.len()).then(|| &raw_title[spans[i].1..spans[i + 1].0]);
        let prev_is_lang =
            i > 0 && prev_sep.is_some_and(is_inline) && is_known_lang_or_sub_code(&spans[i - 1].2);
        let prefix_allowed =
            i == 0 || !prev_sep.is_some_and(is_inline) || (prev_is_lang && prev_sep == next_sep);
        let next_inline = i + 1 < spans.len()
            && next_sep.is_some_and(is_inline)
            && is_known_lang_or_sub_code(&spans[i + 1].2)
            && !(i + 2 < spans.len()
                && is_inline(&raw_title[spans[i + 1].1..spans[i + 2].0])
                && is_sub_word(&spans[i + 2].2));
        if tok != "subbed" && prefix_allowed && next_inline {
            let hyphen_only = next_sep == Some("-");
            let mut j = i + 1;
            while j < spans.len()
                && is_known_lang_or_sub_code(&spans[j].2)
                && if hyphen_only {
                    matches!(
                        &raw_title[spans[j - 1].1..spans[j].0],
                        "-" | "/" | "+" | "&"
                    )
                } else {
                    is_inline(&raw_title[spans[j - 1].1..spans[j].0])
                }
            {
                is_sub_tok[j] = true;
                j += 1;
            }
        } else if prev_is_lang && !next_inline {
            is_sub_tok[i - 1] = true;
        }
    }

    let mut audio_langs = std::collections::BTreeSet::new();
    let mut subtitle_langs = std::collections::BTreeSet::new();
    let mut has_audio_japanese_code = false;

    for (i, (_, _, tok)) in spans.iter().enumerate() {
        if let Some(lang) = oracle_lang_name(tok) {
            if is_sub_tok[i] {
                subtitle_langs.insert(lang);
            } else {
                audio_langs.insert(lang);
                if matches!(tok.as_str(), "jpn" | "jap" | "ja") {
                    has_audio_japanese_code = true;
                }
            }
        }
    }

    LanguagePositionScan {
        audio_langs,
        subtitle_langs,
        has_audio_japanese_code,
    }
}

fn is_known_lang_or_sub_code(tok: &str) -> bool {
    oracle_lang_name(tok).is_some() || tok == "spa"
}

fn oracle_lang_name(tok: &str) -> Option<&'static str> {
    match tok {
        "arabic" | "ara" => Some("arabic"),
        "chinese" | "cht" | "chs" | "mandarin" => Some("chinese"),
        "danish" | "dan" => Some("danish"),
        "dutch" | "nld" => Some("dutch"),
        "english" | "eng" | "en" => Some("english"),
        "finnish" | "fin" => Some("finnish"),
        "truefrench" | "french" | "vff" | "vfq" | "fre" => Some("french"),
        "german" | "ger" | "deu" => Some("german"),
        "hindi" | "hin" => Some("hindi"),
        "italian" | "ita" => Some("italian"),
        "japanese" | "jpn" | "jap" | "ja" => Some("japanese"),
        "korean" | "kor" => Some("korean"),
        "norwegian" | "nor" => Some("norwegian"),
        "polish" | "pol" => Some("polish"),
        "portuguese" | "por" => Some("portuguese"),
        "russian" | "rus" => Some("russian"),
        "spanish" | "esp" => Some("spanish"),
        "swedish" | "swe" => Some("swedish"),
        "thai" | "tha" => Some("thai"),
        "turkish" | "tur" => Some("turkish"),
        _ => None,
    }
}

fn strip_trailing_explicit_season_marker(title: &str) -> Option<&str> {
    let trimmed = title.trim();
    if let Some(before) = strip_trailing_legacy_season_fragment(trimmed) {
        let mut num_end = before.len();
        let lower = before.to_ascii_lowercase();
        if let Some(stripped) = lower
            .strip_suffix("st")
            .or_else(|| lower.strip_suffix("nd"))
            .or_else(|| lower.strip_suffix("rd"))
            .or_else(|| lower.strip_suffix("th"))
        {
            num_end = stripped.len();
        }
        let num_start = before[..num_end]
            .rfind(|c: char| !c.is_ascii_digit())
            .map_or(0, |idx| idx + 1);
        if num_start < num_end && before[num_start..num_end].parse::<u32>().is_ok() {
            let prefix = before[..num_start].trim_end_matches([' ', '-', '.', '_', '(']);
            if !prefix.is_empty() {
                return Some(prefix);
            }
        }
    }
    let last_word_start = trimmed.rfind([' ', '.', '_', '-']).map_or(0, |idx| idx + 1);
    let last_word = &trimmed[last_word_start..];
    if last_word.len() >= 2
        && last_word.as_bytes()[0].eq_ignore_ascii_case(&b's')
        && last_word[1..].bytes().all(|b| b.is_ascii_digit())
    {
        let prefix = trimmed[..last_word_start].trim_end_matches([' ', '-', '.', '_']);
        if !prefix.is_empty() {
            return Some(prefix);
        }
    }
    if last_word.bytes().all(|b| b.is_ascii_digit()) && !last_word.is_empty() {
        let before_num = trimmed[..last_word_start].trim_end_matches([' ', '.', '_', '-']);
        if let Some(prefix) = strip_trailing_legacy_season_fragment(before_num) {
            return Some(prefix);
        }
    }
    None
}

fn detect_explicit_season_dash_in_title(raw_title: &str) -> Option<u32> {
    let bytes = raw_title.as_bytes();
    let is_delim =
        |idx: usize| -> bool { bytes.get(idx).is_none_or(|b| !b.is_ascii_alphanumeric()) };
    let parse_digits = |pos: usize, max_len: usize| -> Option<(u32, usize)> {
        let mut end = pos;
        while end < bytes.len() && bytes[end].is_ascii_digit() && end - pos < max_len {
            end += 1;
        }
        if end == pos {
            return None;
        }
        let val = raw_title[pos..end].parse::<u32>().ok()?;
        Some((val, end))
    };
    let has_dash_ep = |mut pos: usize| -> bool {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) != Some(&b'-') {
            return false;
        }
        pos += 1;
        let ws_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos == ws_start {
            return false;
        }
        parse_digits(pos, 4).is_some_and(|(ep, _)| !(1900..=2099).contains(&ep))
    };

    for i in 0..bytes.len() {
        if i > 0 && !is_delim(i - 1) {
            continue;
        }
        if let Some((season, after_num)) = parse_digits(i, 2)
            && season > 0
            && let Some(suffix) = raw_title.get(after_num..after_num + 2)
            && (suffix.eq_ignore_ascii_case("st")
                || suffix.eq_ignore_ascii_case("nd")
                || suffix.eq_ignore_ascii_case("rd")
                || suffix.eq_ignore_ascii_case("th"))
            && bytes
                .get(after_num + 2)
                .is_some_and(|b| matches!(b, b' ' | b'.' | b'_'))
            && raw_title
                .get(after_num + 3..after_num + 9)
                .is_some_and(|s| s.eq_ignore_ascii_case("season"))
            && has_dash_ep(after_num + 9)
        {
            return Some(season);
        }
        if raw_title
            .get(i..i + 6)
            .is_some_and(|s| s.eq_ignore_ascii_case("season"))
            && bytes
                .get(i + 6)
                .is_some_and(|b| matches!(b, b' ' | b'.' | b'_'))
            && let Some((season, after_num)) = parse_digits(i + 7, 2)
            && season > 0
            && has_dash_ep(after_num)
        {
            return Some(season);
        }
        if bytes[i].eq_ignore_ascii_case(&b's')
            && let Some((season, after_num)) = parse_digits(i + 1, 2)
            && season > 0
            && has_dash_ep(after_num)
        {
            return Some(season);
        }
    }
    None
}

fn strip_trailing_legacy_season_fragment(title: &str) -> Option<&str> {
    let trimmed = title.trim();
    if trimmed.len() < 6 {
        return None;
    }
    let split = trimmed.len() - 6;
    if !trimmed.is_char_boundary(split) || !trimmed[split..].eq_ignore_ascii_case("season") {
        return None;
    }
    let before = trimmed[..split].trim_end_matches([' ', '(', '[', '-', '.', '_']);
    (!before.is_empty()).then_some(before)
}

fn detect_multi_season_range_in_title(raw_title: &str) -> Option<(u32, u32)> {
    let bytes = raw_title.as_bytes();
    let is_delim =
        |idx: usize| -> bool { bytes.get(idx).is_none_or(|b| !b.is_ascii_alphanumeric()) };
    let parse_two_digits = |pos: usize| -> Option<(u32, usize)> {
        let mut end = pos;
        while end < bytes.len() && bytes[end].is_ascii_digit() && end - pos < 2 {
            end += 1;
        }
        if end == pos {
            return None;
        }
        let val = raw_title[pos..end].parse::<u32>().ok()?;
        Some((val, end))
    };

    for i in 0..bytes.len() {
        if i > 0 && !is_delim(i - 1) {
            continue;
        }
        if bytes[i].eq_ignore_ascii_case(&b's') {
            if let Some((start, after_start)) = parse_two_digits(i + 1)
                && bytes.get(after_start) == Some(&b'-')
            {
                let next_pos = if bytes
                    .get(after_start + 1)
                    .is_some_and(|b| b.eq_ignore_ascii_case(&b's'))
                {
                    after_start + 2
                } else {
                    after_start + 1
                };
                if let Some((end, after_end)) = parse_two_digits(next_pos)
                    && is_delim(after_end)
                    && end > start
                {
                    return Some((start, end));
                }
            }
            if raw_title
                .get(i..i + 6)
                .is_some_and(|s| s.eq_ignore_ascii_case("season"))
                && let Some(&sep) = bytes.get(i + 6)
                && matches!(sep, b' ' | b'.' | b'_')
                && let Some((start, after_start)) = parse_two_digits(i + 7)
                && bytes.get(after_start) == Some(&b'-')
                && let Some((end, after_end)) = parse_two_digits(after_start + 1)
                && is_delim(after_end)
                && end > start
            {
                return Some((start, end));
            }
        }
    }
    None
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
