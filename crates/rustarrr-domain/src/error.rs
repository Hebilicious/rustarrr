use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum ExtensionError {
    #[error("not found: {message}")]
    NotFound { message: String },
    #[error("unauthorized: {message}")]
    Unauthorized { message: String },
    #[error("rate limited: {message}")]
    RateLimited {
        message: String,
        retry_after_secs: Option<u64>,
    },
    #[error("unavailable: {message}")]
    Unavailable { message: String },
    #[error("invalid input: {message}")]
    InvalidInput { message: String },
    #[error("dmca infringing: {message}")]
    DmcaInfringing { message: String },
    #[error("internal error: {message}")]
    Internal { message: String },
}
