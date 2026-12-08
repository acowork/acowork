//! [`StorageService`] for this node (ADR-123).
//!
//! The middle hop of Gateway → Node → Runtime: it measures the node's own
//! directories, fans out to every hosted Runtime through
//! [`crate::middleware::common::runtime_storage`], and sums the rows. It
//! is a pass-through aggregator, not a governor — a Runtime's retention
//! policy stays in the Runtime (ADR-123 §1.3 red line 3), and the only
//! files this implementation deletes are the node's own logs.

use std::path::PathBuf;
use std::sync::Arc;

use acowork_core::storage::{
    CleanupRequest, CleanupResult, LOG_RETENTION_SECS, StorageReport, dir_bytes,
    purge_files_older_than,
};
use async_trait::async_trait;

use crate::middleware::common::runtime_directory::RuntimePorts;
use crate::middleware::common::runtime_storage::{fetch_report, forward_cleanup};
use crate::model::storage::{NodeStorageRows, StorageCategory};
use crate::service::storage::{StorageError, StorageService};

/// The node's storage capability.
pub struct NodeStorageService {
    home: PathBuf,
    packages_dir: PathBuf,
    runtimes: Arc<dyn RuntimePorts>,
    client: reqwest::Client,
}

impl NodeStorageService {
    pub fn new(home: PathBuf, packages_dir: PathBuf, runtimes: Arc<dyn RuntimePorts>) -> Self {
        Self {
            home,
            packages_dir,
            runtimes,
            client: reqwest::Client::new(),
        }
    }

    /// Validate the whole selection before anything is deleted: a request
    /// naming one cleanable and one forbidden category must not half-run.
    fn plan(ids: &[String]) -> Result<(bool, Vec<&'static str>), StorageError> {
        if ids.is_empty() {
            return Err(StorageError::EmptySelection);
        }
        let mut own_logs = false;
        let mut runtime_ids: Vec<&'static str> = Vec::new();
        for id in ids {
            let Some(category) = StorageCategory::parse(id) else {
                tracing::warn!(
                    category = %id,
                    known = ?StorageCategory::ALL.map(|c| c.id()),
                    "unknown storage category"
                );
                return Err(StorageError::UnknownCategory(id.clone()));
            };
            if !category.cleanable() {
                return Err(StorageError::NotCleanable(category.id().to_string()));
            }
            match category.runtime_id() {
                Some(runtime_id) => runtime_ids.push(runtime_id),
                None => own_logs = true,
            }
        }
        Ok((own_logs, runtime_ids))
    }
}

#[async_trait]
impl StorageService for NodeStorageService {
    async fn report(&self) -> StorageReport {
        let mut rows = NodeStorageRows {
            node_logs: dir_bytes(&self.home.join("logs")).await
                + dir_bytes(&self.home.join("runtime-logs")).await,
            packages: dir_bytes(&self.packages_dir).await,
            ..Default::default()
        };

        for port in self.runtimes.ports().await {
            let Some(report) = fetch_report(&self.client, port).await else {
                continue;
            };
            for item in &report.items {
                match item.id.as_str() {
                    "uploads" => rows.runtime_uploads += item.bytes,
                    "logs" => rows.runtime_logs += item.bytes,
                    "data" => rows.runtime_data += item.bytes,
                    _ => {}
                }
            }
        }

        rows.to_report()
    }

    async fn cleanup(&self, req: CleanupRequest) -> Result<CleanupResult, StorageError> {
        let (own_logs, runtime_ids) = Self::plan(&req.ids)?;

        let mut freed_bytes = 0u64;
        if own_logs {
            freed_bytes +=
                purge_files_older_than(&self.home.join("logs"), LOG_RETENTION_SECS).await;
            freed_bytes +=
                purge_files_older_than(&self.home.join("runtime-logs"), LOG_RETENTION_SECS).await;
        }

        if !runtime_ids.is_empty() {
            for port in self.runtimes.ports().await {
                for id in &runtime_ids {
                    freed_bytes += forward_cleanup(&self.client, port, id).await;
                }
            }
        }

        tracing::info!(freed_bytes, ids = ?req.ids, "node storage cleanup ran");
        Ok(CleanupResult { freed_bytes })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No Runtime is running in these tests — the selection rules are
    /// what is under test, and they must not depend on a live process.
    struct NoRuntimes;

    #[async_trait]
    impl RuntimePorts for NoRuntimes {
        async fn ports(&self) -> Vec<u16> {
            Vec::new()
        }
    }

    fn service(home: PathBuf) -> NodeStorageService {
        NodeStorageService::new(home.clone(), home.join("packages"), Arc::new(NoRuntimes))
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[tokio::test]
    async fn an_empty_selection_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path().to_path_buf());
        assert_eq!(
            svc.cleanup(CleanupRequest { ids: vec![] }).await.unwrap_err(),
            StorageError::EmptySelection
        );
    }

    #[tokio::test]
    async fn data_categories_are_refused_as_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path().to_path_buf());
        for id in ["packages", "runtime-data"] {
            assert_eq!(
                svc.cleanup(CleanupRequest { ids: ids(&[id]) })
                    .await
                    .unwrap_err(),
                StorageError::NotCleanable(id.to_string())
            );
        }
    }

    #[tokio::test]
    async fn an_unknown_category_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = service(tmp.path().to_path_buf());
        assert_eq!(
            svc.cleanup(CleanupRequest { ids: ids(&["uploads"]) })
                .await
                .unwrap_err(),
            StorageError::UnknownCategory("uploads".to_string())
        );
    }

    /// The whole selection is validated before anything runs: a mixed
    /// request must not delete the node's logs and then fail.
    #[tokio::test]
    async fn a_mixed_selection_deletes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = tmp.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let old = logs.join("ancient.log");
        std::fs::write(&old, b"x").unwrap();
        // Backdate beyond the retention window so a purge would take it.
        let ancient = std::time::SystemTime::now()
            - std::time::Duration::from_secs(LOG_RETENTION_SECS + 3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(ancient)
            .unwrap();

        let svc = service(tmp.path().to_path_buf());
        let err = svc
            .cleanup(CleanupRequest { ids: ids(&["node-logs", "packages"]) })
            .await
            .unwrap_err();
        assert_eq!(err, StorageError::NotCleanable("packages".to_string()));
        assert!(old.exists(), "validation must precede any deletion");
    }

    #[tokio::test]
    async fn the_report_always_carries_every_node_row() {
        let tmp = tempfile::tempdir().unwrap();
        let report = service(tmp.path().to_path_buf()).report().await;
        assert_eq!(report.items.len(), StorageCategory::ALL.len());
        assert!(report.items.iter().all(|i| i.bytes == 0));
    }
}
