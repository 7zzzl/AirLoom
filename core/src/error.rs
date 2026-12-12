//! Common error type for the AirLoom core.

use std::path::PathBuf;

/// Errors surfaced by the core library.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("unauthorized peer: {0}")]
    Unauthorized(String),

    #[error("pairing failed: {0}")]
    Pairing(String),

    #[error("path rejected: {0}")]
    PathRejected(String),

    #[error("transfer error: {0}")]
    Transfer(String),

    #[error("invalid pairing payload: {0}")]
    InvalidPayload(String),

    #[error("transport error: {0}")]
    Transport(String),

    #[error("core node is not started")]
    NotStarted,

    #[error("no active peer session")]
    NoSession,

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("file not found or not part of a whitelisted root: {0}")]
    FileNotFound(PathBuf),

    #[error("unsupported: {0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;

impl CoreError {
    pub(crate) fn protocol(msg: impl Into<String>) -> Self {
        CoreError::Protocol(msg.into())
    }

    pub(crate) fn transport(msg: impl Into<String>) -> Self {
        CoreError::Transport(msg.into())
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(err: serde_json::Error) -> Self {
        CoreError::Protocol(format!("json codec: {err}"))
    }
}

impl From<tokio::time::error::Elapsed> for CoreError {
    fn from(err: tokio::time::error::Elapsed) -> Self {
        CoreError::Timeout(err.to_string())
    }
}

impl From<image::ImageError> for CoreError {
    fn from(err: image::ImageError) -> Self {
        CoreError::Unsupported(format!("image decoding failed: {err}"))
    }
}
