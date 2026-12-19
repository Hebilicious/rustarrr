use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum OracleError {
    #[error("missing required environment variable: {0}")]
    MissingEnv(&'static str),
    #[error("http request failed for {endpoint}: {source}")]
    Http {
        endpoint: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("http status {status} from {endpoint}")]
    HttpStatus { endpoint: String, status: u16 },
    #[error("failed to read {path}: {source}")]
    IoRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to write {path}: {source}")]
    IoWrite {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("json error for {context}: {source}")]
    Json {
        context: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("privacy check failed with {count} violation(s): {summary}")]
    PrivacyViolation { count: usize, summary: String },
    #[error("oracle returned no quality profiles for {0}")]
    EmptyProfiles(&'static str),
    #[error(
        "inconsistent oracle snapshot for {app}: unknown custom format referenced in {context}"
    )]
    UnknownCustomFormat {
        app: &'static str,
        context: &'static str,
    },
}
