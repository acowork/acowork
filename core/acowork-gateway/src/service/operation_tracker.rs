//! Operation tracking service (ADR-133 / G-002 / ADR-059 §6.2).
//!
//! HTTP adapters insert Accepted / Committed records through this trait
//! instead of `AppState.operation_store`. MQTT dispatch keeps its own
//! [`SharedOperationStore`] Arc — boot wires the same Arc behind both.

use std::sync::Arc;

use acowork_core::operation::{OperationId, OperationRecord, OperationState};

use crate::middleware::common::operation_store::SharedOperationStore;

/// Build the production tracker around a shared store.
pub fn new_operation_tracker(
    operation_store: SharedOperationStore,
) -> Arc<dyn OperationTrackerService> {
    Arc::new(GatewayOperationTracker { operation_store })
}

/// In-memory operation ledger used by HTTP mutation handlers.
pub trait OperationTrackerService: Send + Sync {
    /// Insert a fresh record. Returns `false` when the id already exists
    /// (idempotent duplicate submit, ADR-059 §7.4).
    fn insert(&self, record: OperationRecord) -> bool;

    /// Look up a record by id.
    fn get(&self, operation_id: &OperationId) -> Option<OperationRecord>;

    /// Transition a record; terminal states are sticky.
    fn transition(
        &self,
        operation_id: &OperationId,
        state: OperationState,
        resource_version: Option<u64>,
        terminal_error: Option<acowork_core::error_codes::StructuredErrorBody>,
    ) -> Option<OperationRecord>;

    /// Shared store Arc (MQTT / tests that already hold the concrete type).
    fn shared(&self) -> SharedOperationStore;
}

/// Production [`OperationTrackerService`] — same Arc MQTT dispatch uses.
struct GatewayOperationTracker {
    operation_store: SharedOperationStore,
}

impl OperationTrackerService for GatewayOperationTracker {
    fn insert(&self, record: OperationRecord) -> bool {
        self.operation_store.insert(record)
    }

    fn get(&self, operation_id: &OperationId) -> Option<OperationRecord> {
        self.operation_store.get(operation_id)
    }

    fn transition(
        &self,
        operation_id: &OperationId,
        state: OperationState,
        resource_version: Option<u64>,
        terminal_error: Option<acowork_core::error_codes::StructuredErrorBody>,
    ) -> Option<OperationRecord> {
        self.operation_store
            .transition(operation_id, state, resource_version, terminal_error)
    }

    fn shared(&self) -> SharedOperationStore {
        self.operation_store.clone()
    }
}
