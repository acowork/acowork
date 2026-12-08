//! Process-wide MQTT publish seam (ADR-055 §6.2).
//!
//! Holds the daemon's SHARED client handle (not a snapshot of the client)
//! so replies and retained-snapshot republishes keep flowing through the
//! current connection after a soft-restart swaps the inner `AsyncClient`.
//!
//! Reusable middleware: it knows how to publish an envelope and nothing
//! about which capability asked. A publish with no dispatcher installed is
//! an error, never a silent drop — the caller must be able to tell that the
//! message did not leave.

use std::sync::{Arc, OnceLock};
use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, InstalledAgentInfo, NodeEvent};
use rumqttc::{AsyncClient, QoS};
use tokio::sync::Mutex;

static CLIENT: OnceLock<Arc<Mutex<AsyncClient>>> = OnceLock::new();

pub fn install(shared: Arc<Mutex<AsyncClient>>) {
    let _ = CLIENT.set(shared);
}

pub async fn publish(topic: String, event: NodeEvent) -> Result<(), crate::model::error::NodeError> {
    let envelope = DataEnvelope {
        version: 1,
        payload: Some(data_envelope::Payload::NodeEvent(event)),
    };
    publish_envelope(topic, envelope, false).await
}

/// Publish a retained installed-agent inventory entry (ADR-055 §6.5).
pub async fn publish_installed_info(
    topic: String,
    info: InstalledAgentInfo,
) -> Result<(), crate::model::error::NodeError> {
    let envelope = DataEnvelope {
        version: 1,
        payload: Some(data_envelope::Payload::InstalledAgentInfo(info)),
    };
    publish_envelope(topic, envelope, true).await
}

/// Clear a retained installed-agent entry (uninstall) — an empty
/// retained payload removes the broker's retained message.
pub async fn clear_installed_info(topic: String) -> Result<(), crate::model::error::NodeError> {
    publish_raw(topic, Vec::new(), true).await
}

/// Clear the retained node-local LSP relay state (shutdown / leave)
/// — empty retained payloads remove the broker's retained messages.
pub async fn clear_lsps_state(node_id: &str) -> Result<(), crate::model::error::NodeError> {
    use acowork_core::node::{node_lsps_topic, node_sidecar_status_topic};
    publish_raw(node_lsps_topic(node_id), Vec::new(), true).await?;
    publish_raw(node_sidecar_status_topic(node_id, "lsp_relay"), Vec::new(), true).await
}

/// Publish an arbitrary retained envelope on the daemon's shared
/// MQTT client (the node HTTP services use it to republish a
/// snapshot after a local mutation — e.g. the ADR-075 D4 rename).
pub async fn publish_envelope(
    topic: String,
    envelope: DataEnvelope,
    retained: bool,
) -> Result<(), crate::model::error::NodeError> {
    let payload = prost::Message::encode_to_vec(&envelope);
    publish_raw(topic, payload, retained).await
}

async fn publish_raw(
    topic: String,
    payload: Vec<u8>,
    retained: bool,
) -> Result<(), crate::model::error::NodeError> {
    match CLIENT.get() {
        Some(shared) => {
            let client = shared.lock().await.clone();
            client
                .publish(topic.clone(), QoS::AtLeastOnce, retained, payload)
                .await
                .map_err(|e| {
                    crate::model::error::NodeError::Mqtt(format!("Node publish '{topic}': {e}"))
                })
        }
        // A publish with no dispatcher is a message that did NOT leave
        // this process. Reporting it as `Ok` is how "the inventory was
        // refreshed" became a lie one layer above (the identity-refresh
        // route answered 200 while nothing was published, and the Runtime
        // then reported `Projected`). Callers that want to ignore it may
        // — but they cannot do so by accident any more.
        None => Err(crate::model::error::NodeError::Mqtt(format!(
            "node MQTT dispatcher is not installed — cannot publish '{topic}'"
        ))),
    }
}

/// The daemon's shared client handle, if the dispatcher is installed.
/// For the few publishes that need a client rather than an envelope.
pub fn shared_client() -> Option<Arc<Mutex<AsyncClient>>> {
    CLIENT.get().cloned()
}
