//! Provider protocol-probe service (ADR-133 / G-001).
//!
//! HTTP adapters run save-time and on-demand probes through this trait instead
//! of calling free functions with `AppState`. The domain keeps the free
//! functions for unit tests; the trait wraps them with SharedState + ProbeCache
//! and a late-bound MQTT republish trigger.

use std::sync::Arc;

use async_trait::async_trait;
use acowork_core::protocol::ProviderListItem;

pub use crate::middleware::domain::probe::{
    ProbeError, ProbeOutcome, ProbeReport, ProbeTier,
};

use crate::middleware::domain::probe::ProbeCache;
use crate::startup::state::SharedState;

/// Build the production probe service (publisher attached later at boot).
pub fn new_gateway_probe_service(
    state: SharedState,
    probe_cache: Arc<ProbeCache>,
) -> Arc<dyn ProbeService> {
    Arc::new(crate::middleware::domain::probe::GatewayProbeService::new(
        state,
        probe_cache,
    ))
}

/// Protocol-probe orchestration used by HTTP adapters.
#[async_trait]
pub trait ProbeService: Send + Sync {
    /// Late-bind the MQTT global-resources republish trigger constructed at boot.
    fn attach_publisher(&self, trigger: crate::adapter::mqtt::MqttPublisherTrigger);

    /// D12 save-time batch: probe changed rows and persist verdicts.
    async fn run_save_time_probes(
        &self,
        provider_id: &str,
        previous: Option<ProviderListItem>,
        probe_inputs_changed: bool,
    ) -> Vec<ProbeReport>;

    /// D10 on-demand probe for one `(provider, model, protocol)`.
    async fn probe_one(
        &self,
        provider_id: &str,
        model: &str,
        protocol: &str,
        tier: ProbeTier,
        force: bool,
    ) -> Result<ProbeOutcome, ProbeError>;
}
