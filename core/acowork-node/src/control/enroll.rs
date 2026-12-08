//! Node enrollment (ADR-055 Phase 5a, §6.12).
//!
//! S3 step 2: moved out of `control/mod.rs` unchanged. Enrollment is
//! idempotent and re-run on every (re)connect; the reply is what turns a
//! node's local identity into an enrolled one.

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, NodeEnroll};
use acowork_core::node::node_enroll_topic;

use crate::config::NodeConfig;
use crate::identity::NodeIdentity;
use crate::model::node_info::build_node_info;
use prost::Message as _;
use rumqttc::{AsyncClient, QoS};
use std::sync::Arc;
use tokio::sync::RwLock;

/// closed, matching the pre-Phase-5a behavior.
/// ADR-055 Phase 5a: build the NodeEnroll request envelope.
///
/// Enrollment is idempotent and re-run on every (re)connect: a node
/// that already holds a Gateway-issued node_token presents it as the
/// enrollment credential, so the Gateway can re-sync its store (e.g.
/// after its `node_tokens.json` was lost) — the Gateway mints a fresh
/// token in that case and the `enroll_result` reply updates the local
/// identity. A one-shot-only enrollment could otherwise strand a node
/// with a token the Gateway no longer recognizes, turning every
/// reverse-proxied request into a 403 "invalid node token".
///
/// A node with NO credential (no `--token`, no persisted node_token)
/// still sends the request with an empty `enrollment_token` instead
/// of staying silent: with `mqtt.auth_enabled = false` the Gateway
/// skips token validation (ADR-055 §6.8) and mints the first
/// long-lived token, which is what lets the fail-closed node reverse
/// proxy open for the Gateway. With auth on the Gateway answers
/// `rejected` ("enrollment token required"); the node keeps failing
pub(super) fn build_enroll_payload(identity: &NodeIdentity, config: &NodeConfig) -> DataEnvelope {
    // The one-time enrollment token (first boot, passed via CLI) wins;
    // a persisted node_token doubles as the credential on re-enroll.
    let token = config
        .token
        .as_deref()
        .filter(|t| !t.is_empty())
        .or(identity.node_token.as_deref())
        .unwrap_or_default();
    let info = build_node_info(identity, config, &config.advertise_host, 0);
    let enroll = NodeEnroll {
        node_id: identity.node_id.clone(),
        os: info.os,
        arch: info.arch,
        node_version: info.node_version,
        protocol_version: info.protocol_version,
        capabilities: info.capabilities,
        enrollment_token: token.to_string(),
    };
    DataEnvelope {
        version: 1,
        payload: Some(data_envelope::Payload::NodeEnroll(enroll)),
    }
}

/// Publish the enrollment request on `acowork/nodes/{id}/enroll`
/// (QoS 1, non-retained). Returns true when the request was actually
/// published. Re-run on every (re)connect by the bootstrap —
/// idempotent: the Gateway reuses the node's token when the presented
/// credential still matches (see `build_enroll_payload`).
pub(super) async fn publish_enroll(
    client: &AsyncClient,
    identity: &NodeIdentity,
    config: &NodeConfig,
) -> bool {
    let envelope = build_enroll_payload(identity, config);
    let topic = node_enroll_topic(&identity.node_id);
    match client
        .publish(
            topic.clone(),
            QoS::AtLeastOnce,
            false,
            prost::Message::encode_to_vec(&envelope),
        )
        .await
    {
        Ok(()) => {
            tracing::info!(topic = %topic, "Node enrollment request published");
            true
        }
        Err(e) => {
            tracing::warn!(error = %e, topic = %topic, "Failed to publish enrollment request");
            false
        }
    }
}

/// Handle an `acowork/nodes/{id}/enroll_result` reply: persist the
/// Gateway-issued node_token into identity.json. Returns true when
/// the topic was an enroll_result (consumed).
///
/// Idempotent (ADR-055 §6.12): a same-token reply is a no-op. When
/// the Gateway mints a NEW token (its own `node_tokens.json` was
/// lost between restarts, so a re-enroll could not reuse the old
/// one), the reply overwrites the local token — the Gateway is the
/// authority, and only `status=ok` + non-empty replies reach this
/// point, so a stale/error reply can never clear or corrupt the
/// stored credential.
pub(super) async fn handle_enroll_result(
    topic: &str,
    payload: &[u8],
    identity: &Arc<RwLock<NodeIdentity>>,
    home: &std::path::Path,
) -> bool {
    let Some(node_id) = topic
        .strip_prefix("acowork/nodes/")
        .and_then(|rest| rest.strip_suffix("/enroll_result"))
    else {
        return false;
    };
    let Ok(envelope) = DataEnvelope::decode(payload) else {
        tracing::warn!(topic, "Undecodable enroll_result payload");
        return true;
    };
    let Some(data_envelope::Payload::NodeEnrollResult(result)) = envelope.payload else {
        return true;
    };
    if result.node_id != node_id {
        tracing::warn!(
            topic,
            result_node = %result.node_id,
            "enroll_result node_id does not match topic"
        );
        return true;
    }
    if result.status != "ok" || result.node_token.is_empty() {
        tracing::warn!(
            topic,
            status = %result.status,
            message = %result.message,
            "Enrollment rejected by Gateway — no node token issued"
        );
        return true;
    }
    let mut id = identity.write().await;
    if id.node_token.as_deref() == Some(result.node_token.as_str()) {
        return true; // Same token — nothing to do.
    }
    id.set_node_token(Some(result.node_token.clone()));
    match id.save(home) {
        Ok(()) => tracing::info!(
            node_id = %id.node_id,
            "Node token persisted to identity.json"
        ),
        Err(e) => tracing::warn!(error = %e, "Failed to persist node_token to identity.json"),
    }
    true
}
