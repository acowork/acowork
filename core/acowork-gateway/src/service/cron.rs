//! Cron scheduling service (ADR-133).
//!
//! Trait covers the HTTP CRUD surface. The façade re-exports keep
//! `CronEntry` / `CronEntryPatch` / store types available at `service::cron`.

use async_trait::async_trait;

pub use crate::middleware::domain::cron::*;

use std::sync::Arc;
use tokio::sync::RwLock;

use crate::startup::state::GatewayState;

/// Agent-scoped cron CRUD used by the HTTP adapter.
#[async_trait]
pub trait CronService: Send + Sync {
    /// Whether `agent_id` is an installed agent (HTTP 404 gate).
    async fn agent_installed(&self, agent_id: &str) -> bool;

    /// Live scheduler entries for one agent.
    async fn list_for_agent(&self, agent_id: &str) -> Vec<CronEntry>;

    /// Register a full entry; returns the stored entry.
    // Mirrors `CronEntry`'s own options one-for-one, the way
    // `middleware::domain::cron::register_full` already does: a struct only for
    // this call would be a second shape of the same data.
    #[allow(clippy::too_many_arguments)]
    async fn add(
        &self,
        agent_id: &str,
        schedule: &str,
        action: &str,
        params: serde_json::Value,
        timezone: Option<String>,
        enabled: bool,
        max_runs: Option<u32>,
        expires_at: Option<i64>,
    ) -> Result<CronEntry, String>;

    /// Patch one entry owned by `agent_id`.
    async fn patch(
        &self,
        agent_id: &str,
        cron_id: &str,
        patch: CronEntryPatch,
    ) -> Result<CronEntry, String>;

    /// Remove one entry owned by `agent_id`.
    async fn remove(&self, agent_id: &str, cron_id: &str) -> Result<(), String>;

    /// Remove by cron id alone (transport-agnostic handler / MQTT surface).
    /// Returns whether an entry was removed.
    async fn remove_by_id(&self, cron_id: &str) -> bool;
}

/// Production cron service bound to shared gateway state.
pub fn new_gateway_cron_service(state: Arc<RwLock<GatewayState>>) -> Arc<dyn CronService> {
    Arc::new(crate::middleware::domain::cron::GatewayCronService::new(
        state,
    ))
}
