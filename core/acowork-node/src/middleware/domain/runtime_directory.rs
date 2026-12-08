//! The process-table-backed [`RuntimePorts`] provider.
//!
//! Transitional (S2): reads `crate::state::SharedNodeState` until the
//! unit table becomes a standalone handle. It takes the read lock only
//! long enough to copy the ports out — no fan-out ever runs under it.

use async_trait::async_trait;

use crate::middleware::common::runtime_directory::RuntimePorts;
use crate::state::SharedNodeState;

/// Live Runtime ports, read from the node's unit table.
pub struct StateRuntimePorts {
    node: SharedNodeState,
}

impl StateRuntimePorts {
    pub fn new(node: SharedNodeState) -> Self {
        Self { node }
    }
}

#[async_trait]
impl RuntimePorts for StateRuntimePorts {
    async fn ports(&self) -> Vec<u16> {
        self.node
            .read()
            .await
            .running_slots()
            .iter()
            .map(|slot| slot.http_port)
            .collect()
    }
}
