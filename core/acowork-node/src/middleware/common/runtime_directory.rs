//! Which Runtime loopback ports are live on this node — the seam a
//! fan-out capability needs, without knowing the process table.
//!
//! ADR-055 §6.4: the `{instance_id} → loopback port` mapping is the
//! node's private business, so a capability that must reach every hosted
//! Runtime asks this instead of reading the table itself.

use async_trait::async_trait;

#[async_trait]
pub trait RuntimePorts: Send + Sync {
    /// Loopback HTTP ports of the committed `Running` units.
    async fn ports(&self) -> Vec<u16>;
}
