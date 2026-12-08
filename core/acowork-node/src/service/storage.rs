//! Node storage capability (ADR-123) — the node's own rows plus the
//! fan-out over the Runtimes it hosts.
//!
//! The DTOs are the shared wire contract in `acowork_core::storage`, so
//! the Gateway's unified cache card and this service speak the same
//! types end to end.
//!
//! The service is a pass-through aggregator, not a governor: a Runtime's
//! retention policy stays in the Runtime (ADR-123 §1.3 red line 3).

use acowork_core::storage::{CleanupRequest, CleanupResult, StorageReport};
use async_trait::async_trait;
use thiserror::Error;

/// Why a cleanup request was refused. The adapter maps each variant to a
/// status code; the service itself knows nothing about HTTP.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StorageError {
    /// Nothing selected — a cleanup with an empty id list is a caller
    /// bug, not a no-op. Maps to HTTP 400.
    #[error("no storage categories selected")]
    EmptySelection,

    /// The category exists but holds data, not cache (`packages`,
    /// `runtime-data`). Maps to HTTP 409.
    #[error("storage category is not cleanable: {0}")]
    NotCleanable(String),

    /// The category is not one this node reports. Maps to HTTP 400.
    #[error("unknown storage category: {0}")]
    UnknownCategory(String),
}

/// The node's storage report + cleanup capability.
#[async_trait]
pub trait StorageService: Send + Sync {
    /// The node's rows, including the summed Runtime rows. A Runtime that
    /// does not answer within its budget simply contributes nothing this
    /// round — the report never fails on a stalled Runtime.
    async fn report(&self) -> StorageReport;

    /// Clean the selected categories: the node's own logs locally, the
    /// Runtime categories by forwarding to every hosted Runtime.
    async fn cleanup(&self, req: CleanupRequest) -> Result<CleanupResult, StorageError>;
}
