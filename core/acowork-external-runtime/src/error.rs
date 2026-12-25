//! Error types for the external glue runtime (design 40).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ExtRuntimeError {
    #[error("profile not found: {0}")]
    ProfileNotFound(String),

    #[error("invalid profile at {path}: {message}")]
    InvalidProfile { path: String, message: String },

    #[error("unsupported transport: {0}")]
    UnsupportedTransport(String),

    #[error("driver not ready: {0}")]
    DriverNotReady(String),

    #[error("session error: {0}")]
    Session(String),

    #[error("unsupported option: {0}")]
    UnsupportedOption(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Toml(#[from] toml::de::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, ExtRuntimeError>;
