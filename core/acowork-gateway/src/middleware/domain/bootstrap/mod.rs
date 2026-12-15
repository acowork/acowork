//! ADR-059: Bootstrap capability-readiness aggregation.
//!
//! This module owns the Gateway's internal readiness picture. It does
//! NOT expose subsystem names or detail on the wire — every external
//! consumer sees only the aggregated `BootstrapPhase` plus the
//! protocol-level fields (`instance_id` / `version` / `phase_detail` /
//! `issued_at_ms`) defined in [`proto::acowork::mqtt::v1::BootstrapState`].
//!
//! Layout:
//! - [`registry`] — `SubsystemReadinessRegistry`: per-subsystem readiness
//!   state, the internal event bus, and the readiness handles that
//!   subsystems use to publish `ready` / `failed`.
//! - [`orchestrator`] — `BootstrapOrchestrator`: subscribes to the
//!   registry's events, recomputes the aggregated phase, and exposes
//!   the snapshot for the protocol publisher (Phase 1) and the HTTP
//!   `/api/bootstrap` projection (Phase 1.3).
//!
//! OCP boundary (ADR-059 §5.4): adding/removing/renaming a subsystem
//! MUST NOT change this module's public API or the wire-level types.
//! The registry accepts an arbitrary set of subsystem IDs at runtime;
//! the orchestrator only reasons about whether a subsystem is required
//! vs optional, not what it is named.

pub mod orchestrator;
pub mod registry;

pub use orchestrator::{BootstrapOrchestrator, BootstrapSnapshot};
pub use registry::{
    ReadinessKind, ReadinessUpdate, SharedSubsystemReadinessRegistry, SubsystemHandle,
    SubsystemId, SubsystemReadinessRegistry, SubsystemState,
};

/// Protocol version of the BootstrapState wire format.
///
/// Bumped on incompatible wire-format changes. Internal aggregation
/// logic is allowed to evolve freely without bumping this constant.
pub const BOOTSTRAP_PROTOCOL_VERSION: u32 = 1;

/// Production [`crate::service::BootstrapReadinessService`] — gateway
/// state for orchestrator snapshots plus a late-bound registry slot.
pub struct GatewayBootstrapReadiness {
    state: std::sync::Arc<tokio::sync::RwLock<crate::startup::state::GatewayState>>,
    registry: std::sync::Mutex<Option<SharedSubsystemReadinessRegistry>>,
}

impl GatewayBootstrapReadiness {
    pub fn new(
        state: std::sync::Arc<tokio::sync::RwLock<crate::startup::state::GatewayState>>,
    ) -> Self {
        Self {
            state,
            registry: std::sync::Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl crate::service::BootstrapReadinessService for GatewayBootstrapReadiness {
    fn attach_registry(&self, registry: SharedSubsystemReadinessRegistry) {
        *self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(registry);
    }

    fn registry(&self) -> Option<SharedSubsystemReadinessRegistry> {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn is_ready(&self, id: &SubsystemId) -> Option<bool> {
        self.registry().map(|reg| reg.is_ready(id))
    }

    async fn snapshot(&self) -> Option<BootstrapSnapshot> {
        let gw = self.state.read().await;
        gw.bootstrap
            .orchestrator
            .as_ref()
            .map(|o| o.snapshot())
    }
}