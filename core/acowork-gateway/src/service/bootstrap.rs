//! Bootstrap readiness service (ADR-133 / G-001).
//!
//! HTTP consumers ask "is node X ready?" and "what is the aggregated
//! snapshot?" through this trait instead of poking
//! `AppState.bootstrap_registry` / `GatewayState.bootstrap.orchestrator`
//! directly. MQTT dispatch keeps its own registry handle for register /
//! deregister writes; HTTP only needs the read + late-bind surface.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

pub use crate::middleware::domain::bootstrap::*;

use crate::startup::state::GatewayState;

/// Build the production readiness service (registry attached later at boot).
pub fn new_gateway_bootstrap_readiness(
    state: Arc<RwLock<GatewayState>>,
) -> Arc<dyn BootstrapReadinessService> {
    Arc::new(crate::middleware::domain::bootstrap::GatewayBootstrapReadiness::new(state))
}

/// Read-side bootstrap readiness used by HTTP adapters.
#[async_trait]
pub trait BootstrapReadinessService: Send + Sync {
    /// Late-bind the shared registry constructed during Gateway boot.
    fn attach_registry(&self, registry: SharedSubsystemReadinessRegistry);

    /// Concrete registry for rare writer paths (e.g. node teardown cleanup).
    fn registry(&self) -> Option<SharedSubsystemReadinessRegistry>;

    /// `None` when no registry is attached (MQTT off / tests).
    fn is_ready(&self, id: &SubsystemId) -> Option<bool>;

    /// Latest orchestrator snapshot, if one is attached on gateway state.
    async fn snapshot(&self) -> Option<BootstrapSnapshot>;
}
