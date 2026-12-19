pub mod collector;
pub mod diff;
pub mod error;
pub mod privacy;
pub mod schema;
pub mod synthetic;

use std::path::{Path, PathBuf};

use crate::diff::{CombinedDiffReport, combine_reports, diff_corpus};
use crate::error::OracleError;
use crate::schema::{ParseCorpusFixture, PolicyFixtures};

pub fn default_fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

pub fn load_parse_corpus(path: &Path) -> Result<ParseCorpusFixture, OracleError> {
    let content = std::fs::read_to_string(path).map_err(|source| OracleError::IoRead {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&content).map_err(|source| OracleError::Json {
        context: path.display().to_string(),
        source,
    })
}

pub fn load_policy_fixtures(path: &Path) -> Result<PolicyFixtures, OracleError> {
    let content = std::fs::read_to_string(path).map_err(|source| OracleError::IoRead {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_str(&content).map_err(|source| OracleError::Json {
        context: path.display().to_string(),
        source,
    })
}

pub fn run_offline_diff(
    fixtures_dir: &Path,
    max_buckets: usize,
    samples_per_bucket: usize,
) -> Result<CombinedDiffReport, OracleError> {
    let radarr = load_parse_corpus(&fixtures_dir.join("radarr_parse_corpus.json"))?;
    let sonarr = load_parse_corpus(&fixtures_dir.join("sonarr_parse_corpus.json"))?;

    let radarr_report = diff_corpus(
        &radarr,
        max_buckets,
        samples_per_bucket,
        rustarrr_parse::parse_release,
    );
    let sonarr_report = diff_corpus(
        &sonarr,
        max_buckets,
        samples_per_bucket,
        rustarrr_parse::parse_release,
    );

    Ok(combine_reports(vec![radarr_report, sonarr_report]))
}
