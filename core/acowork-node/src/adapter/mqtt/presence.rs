//! Node presence: the `ready` envelope and its periodic re-assert.
//!
//! Presence is what lets a Gateway distinguish a restarted node from a
//! stale retained record (ADR-113).

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};

use acowork_core::node::{node_ready_topic, node_status_topic};
use rumqttc::QoS;

use crate::middleware::common::mqtt_client::NodeMqttClient;

/// The retained NodeReady envelope. Shared by the ConnAck bootstrap path
/// and the periodic presence re-assert so the two can never drift.
///
/// `boot_epoch` is the discriminator between those two callers' meanings:
/// the ConnAck publish is a boot announcement, the periodic one is a
/// presence heartbeat of the SAME boot. Consumers that owe boot-scoped
/// work (autostart) key on the value, not on the message count.
pub(crate) fn node_ready_envelope(node_id: &str, boot_epoch: u64) -> DataEnvelope {
    DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::NodeReady(
            acowork_core::mqtt_proto::NodeReady {
                node_id: node_id.to_string(),
                protocol_version: 1,
                boot_epoch: u32::try_from(boot_epoch).unwrap_or(u32::MAX),
            },
        )),
    }
}

/// Re-assert the node's retained presence on the CURRENT MQTT connection.
///
/// `NodeMqttClient` (rather than the ConnAck's captured `AsyncClient`) is
/// used deliberately: it resolves the live connection handle, so a
/// soft-restart / sleep-wake reconnect is covered by the same loop.
pub(crate) async fn reassert_presence(client: &NodeMqttClient, node_id: &str, boot_epoch: u64) {
    if let Err(e) = client
        .publish_text(
            &node_status_topic(node_id),
            "online",
            QoS::AtLeastOnce,
            true,
        )
        .await
    {
        tracing::warn!(error = %e, "Failed to re-assert node status=online");
    }
    if let Err(e) = client
        .publish_envelope(
            &node_ready_topic(node_id),
            &node_ready_envelope(node_id, boot_epoch),
            QoS::AtLeastOnce,
            true,
        )
        .await
    {
        tracing::warn!(error = %e, "Failed to re-assert NodeReady (retained)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
    use prost::Message as _;

    /// ADR-113: `NodeReady` is replayable state. The ConnAck bootstrap and
    /// the periodic presence re-assert share this builder — a wrong node id
    /// here would make every re-assert a no-op (the Gateway drops mismatched
    /// announcements), silently restoring the cold-start bug.
    #[test]
    fn node_ready_envelope_carries_the_announcing_node_id() {
        let bytes = prost::Message::encode_to_vec(&node_ready_envelope("node-113", 7));
        let decoded = DataEnvelope::decode(bytes.as_slice()).expect("NodeReady envelope decodes");
        match decoded.payload {
            Some(data_envelope::Payload::NodeReady(ready)) => {
                assert_eq!(ready.node_id, "node-113");
                assert_eq!(ready.protocol_version, 1);
                // The boot epoch is what separates a boot announcement
                // from the 5 s presence re-assert of the same boot — a
                // re-assert that lost it would read as a new boot.
                assert_eq!(ready.boot_epoch, 7);
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }
}
