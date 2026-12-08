//! Node-local filesystem browsing capability (ADR-055 L7-1).
//!
//! Directory listing only — no file content, hidden entries skipped
//! unless the caller opts in, `..` traversal rejected. The Gateway's
//! `/api/fs/browse?target={node_id}` reverse-proxies here, so the rules
//! are the same ones the Gateway-machine listing applies.

use async_trait::async_trait;
use thiserror::Error;

pub use crate::model::fs_browse::{FsBrowseEntry, FsBrowseResponse};

/// What to list. `path` empty or `/` means the root listing (home +
/// platform roots), which is not a directory read.
#[derive(Debug, Clone, Default)]
pub struct BrowseRequest {
    pub path: String,
    pub show_hidden: bool,
}

/// Why a browse was refused. The adapter maps each variant to a status
/// code and the shared error body.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FsBrowseError {
    /// A `..` component in the requested path. Maps to HTTP 400.
    #[error("Path traversal (..) not allowed")]
    Traversal,

    /// The path exists but is not a directory (or does not exist).
    /// Maps to HTTP 400.
    #[error("Path is not a directory: {0}")]
    NotADirectory(String),

    /// The directory could not be read (permissions, I/O). Maps to 500.
    #[error("Failed to read directory: {0}")]
    ReadFailed(String),
}

#[async_trait]
pub trait FsBrowseService: Send + Sync {
    /// List one directory of THIS machine, directories first, each group
    /// sorted case-insensitively by name.
    async fn browse(&self, req: BrowseRequest) -> Result<FsBrowseResponse, FsBrowseError>;
}
