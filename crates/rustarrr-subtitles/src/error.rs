use std::path::PathBuf;

use rustarrr_domain::ExtensionError;
use rustarrr_store::StoreError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SubtitleError {
    #[error("invalid subtitle input: {0}")]
    InvalidInput(String),

    #[error("path `{path}` escapes configured roots")]
    PathContainment { path: PathBuf },

    #[error("subtitle parse error: {0}")]
    Parse(String),

    #[error("subtitle guard rejected candidate: {0}")]
    GuardRejected(String),

    #[error("embedded subtitle extraction failed: {0}")]
    EmbeddedExtraction(String),

    #[error("subtitle sync failed: {0}")]
    Sync(String),

    #[error("subtitle translation failed: {0}")]
    Translation(String),

    #[error("provider error: {0}")]
    Provider(#[from] ExtensionError),

    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type SubtitleResult<T> = Result<T, SubtitleError>;
