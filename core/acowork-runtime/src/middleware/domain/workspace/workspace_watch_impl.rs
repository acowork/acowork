//! Thin [`WorkspaceWatchService`]: same path rules the HTTP handler used.

use std::collections::HashSet;
use std::path::{Component, PathBuf};

use crate::service::workspace_watch::{WorkspaceWatchError, WorkspaceWatchService};
use crate::middleware::domain::tools::workspace_resolver::SharedResolver;
use crate::middleware::domain::workspace::SharedWorkspaceWatcherSet;

pub struct RuntimeWorkspaceWatchService {
    resolver: SharedResolver,
    watchers: SharedWorkspaceWatcherSet,
}

impl RuntimeWorkspaceWatchService {
    pub fn new(resolver: SharedResolver, watchers: SharedWorkspaceWatcherSet) -> Self {
        Self {
            resolver,
            watchers,
        }
    }
}

#[async_trait::async_trait]
impl WorkspaceWatchService for RuntimeWorkspaceWatchService {
    async fn set_targets(
        &self,
        ws_id: &str,
        raw_paths: Vec<String>,
    ) -> Result<(), WorkspaceWatchError> {
        {
            let resolver = self.resolver.read().unwrap_or_else(|e| e.into_inner());
            if resolver.find_by_id(ws_id).is_none() {
                return Err(WorkspaceWatchError::NotFound {
                    ws_id: ws_id.to_string(),
                });
            }
        }

        let mut paths: Vec<PathBuf> = Vec::with_capacity(raw_paths.len());
        for raw in raw_paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                paths.push(PathBuf::from(""));
                continue;
            }
            let p = PathBuf::from(trimmed);
            if p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(WorkspaceWatchError::BadPath {
                    path: trimmed.to_string(),
                });
            }
            paths.push(p);
        }

        let mut seen = HashSet::new();
        paths.retain(|p| seen.insert(p.clone()));

        let watchers = self.watchers.lock().await;
        watchers.set_watch_targets(ws_id, paths);
        Ok(())
    }
}
