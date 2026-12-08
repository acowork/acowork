//! Republish an instance's retained inventory entry (ADR-055 §6.5).
//!
//! A capability that rewrites package content must be able to refresh what
//! the Gateway renders without owning an MQTT client or the HTTP state.
/// The concrete publisher is wired at the adapter edge.

use async_trait::async_trait;

#[async_trait]
pub trait InventoryRepublish: Send + Sync {
    /// Rebuild the entry from disk and publish it. `Err` carries the
    /// user-facing reason — a caller that promises convergence must be
    /// able to tell that the message did not leave.
    async fn republish(&self, instance_id: &str) -> Result<(), String>;
}
