use std::fmt;

use rustarrr_domain::{DownloadProtocol, ExtensionError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::machine::OrchestratorState;
use crate::payload::PayloadRejection;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "snake_case")]
pub enum DownloadFailureCause {
    Infringing {
        code: Option<i32>,
        detail: String,
    },
    InvalidPayload {
        reason: String,
    },
    MagnetConversionStalled {
        detail: String,
    },
    RateLimited {
        retry_after_secs: Option<u64>,
        detail: String,
    },
    Unauthorized {
        detail: String,
    },
    ClientError {
        detail: String,
    },
    Cancelled {
        detail: String,
    },
}

impl DownloadFailureCause {
    pub fn is_reroutable_to_bittorrent(&self) -> bool {
        matches!(self, Self::Infringing { .. })
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Infringing { detail, .. }
            | Self::MagnetConversionStalled { detail }
            | Self::RateLimited { detail, .. }
            | Self::Unauthorized { detail }
            | Self::ClientError { detail }
            | Self::Cancelled { detail } => detail,
            Self::InvalidPayload { reason } => reason,
        }
    }

    pub fn into_extension_error(self) -> ExtensionError {
        match self {
            Self::Infringing { detail, .. } => ExtensionError::DmcaInfringing { message: detail },
            Self::InvalidPayload { reason } => ExtensionError::InvalidInput {
                message: format!("invalid payload: {reason}"),
            },
            Self::MagnetConversionStalled { detail } => ExtensionError::Unavailable {
                message: format!("magnet_conversion stalled: {detail}"),
            },
            Self::RateLimited {
                retry_after_secs,
                detail,
            } => ExtensionError::RateLimited {
                message: detail,
                retry_after_secs,
            },
            Self::Unauthorized { detail } => ExtensionError::Unauthorized { message: detail },
            Self::ClientError { detail } => ExtensionError::Unavailable { message: detail },
            Self::Cancelled { detail } => ExtensionError::InvalidInput { message: detail },
        }
    }

    pub fn from_extension_error(err: &ExtensionError) -> Self {
        match err {
            ExtensionError::DmcaInfringing { message } => Self::Infringing {
                code: None,
                detail: message.clone(),
            },
            ExtensionError::RateLimited {
                message,
                retry_after_secs,
            } => Self::RateLimited {
                retry_after_secs: *retry_after_secs,
                detail: message.clone(),
            },
            ExtensionError::Unauthorized { message } => Self::Unauthorized {
                detail: message.clone(),
            },
            ExtensionError::NotFound { message }
            | ExtensionError::Unavailable { message }
            | ExtensionError::InvalidInput { message }
            | ExtensionError::Internal { message } => Self::ClientError {
                detail: message.clone(),
            },
        }
    }
}

impl fmt::Display for DownloadFailureCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Infringing {
                code: Some(c),
                detail,
            } => {
                write!(f, "infringing (code {c}): {detail}")
            }
            Self::Infringing { code: None, detail } => write!(f, "infringing: {detail}"),
            Self::InvalidPayload { reason } => write!(f, "invalid_payload: {reason}"),
            Self::MagnetConversionStalled { detail } => {
                write!(f, "magnet_conversion_stalled: {detail}")
            }
            Self::RateLimited {
                retry_after_secs: Some(s),
                detail,
            } => write!(f, "rate_limited (retry_after={s}s): {detail}"),
            Self::RateLimited {
                retry_after_secs: None,
                detail,
            } => write!(f, "rate_limited: {detail}"),
            Self::Unauthorized { detail } => write!(f, "unauthorized: {detail}"),
            Self::ClientError { detail } => write!(f, "client_error: {detail}"),
            Self::Cancelled { detail } => write!(f, "cancelled: {detail}"),
        }
    }
}

#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("invalid download transition from {from:?} on event {event}")]
    InvalidTransition {
        from: OrchestratorState,
        event: &'static str,
    },
    #[error("download not found: {0}")]
    NotFound(String),
    #[error("download client not configured for protocol {0:?}")]
    ClientNotConfigured(DownloadProtocol),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("invalid payload: {0}")]
    InvalidPayload(#[from] PayloadRejection),
    #[error("invalid payload: {rejection} (remote cleanup failed for {hash}: {cleanup_error})")]
    InvalidPayloadCleanupFailed {
        rejection: PayloadRejection,
        hash: String,
        cleanup_error: String,
    },
    #[error("store error: {0}")]
    Store(#[from] rustarrr_store::StoreError),
    #[error("policy error: {0}")]
    Policy(#[from] rustarrr_policy::PolicyError),
    #[error("extension error: {0}")]
    Extension(#[from] ExtensionError),
    #[error("io error: {0}")]
    Io(String),
    #[error("serialization error: {0}")]
    Serialization(String),
}

pub type DownloadResult<T> = Result<T, DownloadError>;

impl DownloadError {
    pub(crate) fn into_extension_error(self) -> ExtensionError {
        match self {
            Self::Extension(ext) => ext,
            Self::InvalidPayload(rej) => ExtensionError::InvalidInput {
                message: format!("invalid payload: {rej}"),
            },
            Self::InvalidPayloadCleanupFailed {
                rejection,
                hash,
                cleanup_error,
            } => ExtensionError::InvalidInput {
                message: format!(
                    "invalid payload: {rejection} (remote cleanup failed for {hash}: {cleanup_error})"
                ),
            },
            other => ExtensionError::Unavailable {
                message: other.to_string(),
            },
        }
    }
}
