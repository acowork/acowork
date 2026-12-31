//! Service layer — adapter-facing façades for Gateway capabilities (ADR-133).
//!
//! Adapters (`http` / `mqtt` / `cli` / …) MUST import business capabilities
//! through this module, not `middleware::domain` or the transitional crate-root
//! aliases. Each submodule re-exports the domain (or common) surface so call
//! sites stay behaviour-identical while the dependency arrow is
//! `adapter → service ← domain`.
//!
//! Trait-shaped seams (async_trait + DI slots on `AppState`) are the preferred
//! boundary; façade re-exports remain for types and domain-internal helpers.
//! Residual dual-wire notes: `docs/plan/zh/gateway-layering-debt.md` G-017.

pub mod auth {
    pub use crate::middleware::domain::auth::*;
}
pub mod bootstrap;
pub use bootstrap::BootstrapReadinessService;
pub mod budget {
    pub use crate::middleware::domain::budget::*;
}
pub mod capability {
    pub use crate::middleware::domain::capability::*;
}
pub mod cron;
pub use cron::CronService;
pub mod intent {
    pub use crate::middleware::domain::intent::*;
}
pub mod group_route {
    pub use crate::middleware::domain::group_route::*;
}
pub mod group_panel {
    pub use crate::middleware::domain::group_panel::*;
}
pub mod intent_delivery;
pub use intent_delivery::IntentDeliveryService;
pub mod agent_autostart;
pub use agent_autostart::AgentAutostartService;
pub mod lifecycle {
    pub use crate::middleware::domain::lifecycle::*;
}
pub mod probe {
    pub use crate::middleware::domain::probe::*;
}
pub mod probe_service;
pub use probe_service::ProbeService;
pub mod storage_watch {
    pub use crate::middleware::domain::storage_watch::*;
}
pub mod vault;
pub use vault::VaultService;

pub mod relay_tunnel;
pub use relay_tunnel::RelayTunnelService;
pub mod operation_tracker;
pub use operation_tracker::OperationTrackerService;
pub mod ownership_policy;
pub use ownership_policy::OwnershipPolicyService;
pub mod runtime_endpoint;
pub use runtime_endpoint::RuntimeEndpointService;

pub mod mqtt_control {
    pub use crate::middleware::domain::mqtt_control::*;
}
pub mod node_lifecycle;
pub use node_lifecycle::NodeLifecycleService;
pub mod node_topology;
pub use node_topology::NodeTopologyService;
pub mod node_transport;
pub use node_transport::{NodeAnswer, NodeRequest, NodeTransportError, NodeTransportService};
pub mod agent_presence;
pub use agent_presence::AgentPresenceService;
pub mod mqtt_signal;
pub use mqtt_signal::MqttSignalService;
pub mod hosted_app;
pub use hosted_app::AppFrameworkService;

// Common mechanisms the edge still needs (rate / caches / stores). Kept under
// `service` so adapters never name `middleware::common` for business wiring.
pub mod chat_page {
    pub use crate::middleware::common::chat_page::*;
}
pub mod embedding_providers {
    pub use crate::middleware::common::embedding_providers::*;
}
pub mod interaction_store {
    pub use crate::middleware::common::interaction_store::*;
}
pub mod operation_store {
    pub use crate::middleware::common::operation_store::*;
}
pub mod rate {
    pub use crate::middleware::common::rate::*;
}
pub mod resource_cache {
    pub use crate::middleware::common::resource_cache::*;
}
pub mod security {
    pub use crate::middleware::common::security::*;
}
pub mod util {
    // util items are `pub(crate)`; keep the façade for adapter path stability.
    pub(crate) use crate::middleware::common::util::*;
}
