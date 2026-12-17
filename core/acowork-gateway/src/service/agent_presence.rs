//! Agent presence service (ADR-133 / G-002 / ADR-033).
//!
//! Wraps the MQTT-backed [`SharedAgentRegistry`] (and optional Gateway
//! MQTT client for the stop-path retained offline publish) so HTTP
//! handlers stop locking `AppState.agent_registry` for online-count /
//! snapshot / liveness / instance lookup.
//!
//! IntentDeliveryPlane attach and NodeCleanup still take a raw
//! [`SharedAgentRegistry`] — boot dual-wires the **same** Arc; use
//! [`AgentPresenceService::shared_registry`] when a plane needs it.

use std::sync::Arc;

use async_trait::async_trait;

use crate::middleware::domain::mqtt_control::agent_registry::{
    AgentOnlineState, SharedAgentRegistry,
};
use crate::adapter::mqtt::{GatewayMqttClient, MqttQoS};

/// Build the production presence service around the shared registry.
pub fn new_agent_presence_service(
    registry: SharedAgentRegistry,
    mqtt: Option<Arc<GatewayMqttClient>>,
) -> Arc<dyn AgentPresenceService> {
    Arc::new(GatewayAgentPresence { registry, mqtt })
}

/// Agent online/offline surface used by HTTP adapters.
#[async_trait]
pub trait AgentPresenceService: Send + Sync {
    /// Number of agents currently online.
    async fn online_count(&self) -> usize;

    /// Full registry snapshot (online + offline entries).
    async fn snapshot(&self) -> Vec<(String, AgentOnlineState)>;

    /// Whether `instance_id` is online (broker SoT).
    async fn is_online(&self, instance_id: &str) -> bool;

    /// Full online-state row for one instance, if ever seen.
    async fn instance(&self, instance_id: &str) -> Option<AgentOnlineState>;

    /// Apply a retained status payload into the registry (same path as
    /// the MQTT dispatch loop) — used by stop to mark offline before
    /// the LWT arrives.
    async fn apply_status_bytes(&self, topic: &str, payload: &[u8]);

    /// Publish a retained `AgentStatus` envelope (stop-path Desktop push).
    /// No-op `Ok(())` when MQTT is unavailable.
    async fn publish_retained_status(
        &self,
        topic: &str,
        envelope: &acowork_core::mqtt_proto::DataEnvelope,
    ) -> Result<(), String>;

    /// Shared registry Arc (Intent plane / NodeCleanup / reconcile / tests).
    fn shared_registry(&self) -> SharedAgentRegistry;
}

struct GatewayAgentPresence {
    registry: SharedAgentRegistry,
    mqtt: Option<Arc<GatewayMqttClient>>,
}

#[async_trait]
impl AgentPresenceService for GatewayAgentPresence {
    async fn online_count(&self) -> usize {
        self.registry.read().await.online_count()
    }

    async fn snapshot(&self) -> Vec<(String, AgentOnlineState)> {
        self.registry.read().await.snapshot()
    }

    async fn is_online(&self, instance_id: &str) -> bool {
        self.registry.read().await.is_online(instance_id)
    }

    async fn instance(&self, instance_id: &str) -> Option<AgentOnlineState> {
        self.registry
            .read()
            .await
            .instance(instance_id)
            .cloned()
    }

    async fn apply_status_bytes(&self, topic: &str, payload: &[u8]) {
        self.registry
            .write()
            .await
            .update_from_mqtt(topic, payload);
    }

    async fn publish_retained_status(
        &self,
        topic: &str,
        envelope: &acowork_core::mqtt_proto::DataEnvelope,
    ) -> Result<(), String> {
        let Some(client) = self.mqtt.as_ref() else {
            return Ok(());
        };
        client
            .publish_envelope(topic, envelope, MqttQoS::AtLeastOnce, true)
            .await
            .map_err(|e| e.to_string())
    }

    fn shared_registry(&self) -> SharedAgentRegistry {
        self.registry.clone()
    }
}
