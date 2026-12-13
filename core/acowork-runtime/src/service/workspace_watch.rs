//! Workspace filesystem watch targets (`PUT` watch handler).
//!
//! Validates the workspace id and the relative paths, then replaces the
//! watcher's target list. HTTP status mapping stays in the adapter.

#[derive(Debug)]
pub enum WorkspaceWatchError {
    NotFound { ws_id: String },
    BadPath { path: String },
}

#[async_trait::async_trait]
pub trait WorkspaceWatchService: Send + Sync {
    async fn set_targets(
        &self,
        ws_id: &str,
        raw_paths: Vec<String>,
    ) -> Result<(), WorkspaceWatchError>;
}
