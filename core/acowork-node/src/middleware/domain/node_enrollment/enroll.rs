//! Node enrollment (ADR-055 Phase 5a, §6.12).
//!
//! S3 step 2: moved out of `control/mod.rs` unchanged. Enrollment is
//! idempotent and re-run on every (re)connect; the reply is what turns a
//! node's local identity into an enrolled one.

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, NodeEnroll};
use acowork_core::node::node_enroll_topic;

use crate::model::config::NodeConfig;
use crate::model::identity::NodeIdentity;
use crate::model::node_info::build_node_info;
use prost::Message as _;
use rumqttc::{AsyncClient, QoS};
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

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
pub(crate) fn build_enroll_payload(identity: &NodeIdentity, config: &NodeConfig) -> DataEnvelope {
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
        // ADR-134: empty when the node has no device seed yet (pre-tunnel
        // identity). Gateway treats empty as "no pin check".
        device_pubkey: identity.device_pubkey_b64().unwrap_or_default(),
    };
    DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::NodeEnroll(enroll)),
    }
}

/// Publish the enrollment request on `acowork/nodes/{id}/enroll`
/// (QoS 1, non-retained). Returns true when the request was actually
/// published. Re-run on every (re)connect by the bootstrap —
/// idempotent: the Gateway reuses the node's token when the presented
/// credential still matches (see `build_enroll_payload`).
pub(crate) async fn publish_enroll(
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
pub(crate) async fn handle_enroll_result(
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

/// ADR-134: whether a fresh bootstrap must wait for the Gateway's
/// enrollment reply before announcing NodeReady.
///
/// Only a first boot (no node token yet) whose enroll request was
/// actually published needs the wait — an already-enrolled reconnect
/// already holds its credential and must announce readiness immediately.
pub(crate) fn should_wait_for_enroll_reply(had_token: bool, enroll_sent: bool) -> bool {
    !had_token && enroll_sent
}

/// ADR-134: bounded wait for the message callback to consume an
/// `enroll_result` (watch counter bumped past `cursor`).
///
/// Returns `true` when a reply was observed (token issued or rejected —
/// the caller inspects the identity to tell them apart), `false` on
/// timeout or a closed channel. The bump is a counter rather than a flag
/// so a reconnect's wait cannot be satisfied by a reply from an earlier
/// session.
pub(crate) async fn wait_for_enroll_reply(
    rx: &mut watch::Receiver<u64>,
    cursor: u64,
    timeout: std::time::Duration,
) -> bool {
    let wait = async {
        loop {
            if *rx.borrow() > cursor {
                return true;
            }
            if rx.changed().await.is_err() {
                return false;
            }
        }
    };
    matches!(tokio::time::timeout(timeout, wait).await, Ok(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
    use acowork_core::node::{node_enroll_result_topic, NODE_PROTOCOL_VERSION};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    use crate::model::identity::EnrollmentState;
    use crate::test_support::test_config;

    fn test_identity() -> NodeIdentity {
        NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "gpu-1".to_string(),
            node_token: None,
            gateway_addr: Some("127.0.0.1:19875".to_string()),
            enrollment: EnrollmentState::Created,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
            gateway_id: None,
        }
    }

    fn enroll_result_envelope(node_token: &str, status: &str) -> Vec<u8> {
        let result = acowork_core::mqtt_proto::NodeEnrollResult {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_token: node_token.to_string(),
            status: status.to_string(),
            message: "test reply".to_string(),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeEnrollResult(result)),
        };
        prost::Message::encode_to_vec(&envelope)
    }

    #[test]
    fn build_enroll_payload_with_token() {
        let config = NodeConfig {
            token: Some("tok-1234".to_string()),
            ..test_config()
        };
        let envelope = build_enroll_payload(&test_identity(), &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.node_id, "0f0e0d0c-0b0a-4009-8007-060504030201");
        assert_eq!(enroll.enrollment_token, "tok-1234");
        assert_eq!(enroll.protocol_version, NODE_PROTOCOL_VERSION);
        assert!(!enroll.capabilities.is_empty());
        assert!(!enroll.os.is_empty() && !enroll.arch.is_empty());
    }

    #[test]
    fn build_enroll_payload_without_credential_keeps_empty_token() {
        // No CLI token, no persisted node_token → the payload is still
        // built, with an empty credential: the Gateway decides (auth
        // off → mint the first token; auth on → reject). Staying
        // silent here would strand the node with no token, and the
        // fail-closed reverse proxy would 403 every request.
        let envelope = build_enroll_payload(&test_identity(), &test_config());
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert!(enroll.enrollment_token.is_empty());

        // Holds a node_token → the token doubles as the credential
        // (idempotent re-enrollment; the Gateway can re-sync its store
        // after a loss).
        let mut identity = test_identity();
        identity.node_token = Some("existing-token".to_string());
        let config = NodeConfig {
            token: None,
            ..test_config()
        };
        let envelope = build_enroll_payload(&identity, &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.enrollment_token, "existing-token");
        // The CLI-provided one-time token still wins over the persisted one.
        identity.node_token = Some("persisted-token".to_string());
        let config = NodeConfig {
            token: Some("tok-1234".to_string()),
            ..test_config()
        };
        let envelope = build_enroll_payload(&identity, &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.enrollment_token, "tok-1234");
    }

    #[tokio::test]
    async fn enroll_result_persists_node_token_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let identity = Arc::new(RwLock::new(test_identity()));
        let topic = node_enroll_result_topic(&identity.read().await.node_id);
        let payload = enroll_result_envelope("tok-node-0001", "ok");

        assert!(handle_enroll_result(&topic, &payload, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0001")
        );
        // Persisted to disk.
        let loaded = NodeIdentity::load_for(home, "127.0.0.1:19875")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.node_token.as_deref(), Some("tok-node-0001"));

        // Idempotent: a same-token reply is a no-op (no overwrite churn).
        let same = enroll_result_envelope("tok-node-0001", "ok");
        assert!(handle_enroll_result(&topic, &same, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0001")
        );

        // The Gateway is authoritative: a re-enrollment that mints a
        // NEW token (its own store was lost) updates the local token.
        let renewed = enroll_result_envelope("tok-node-0002", "ok");
        assert!(handle_enroll_result(&topic, &renewed, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0002"),
            "status=ok reply with a new token must re-sync the identity"
        );
        let loaded = NodeIdentity::load_for(home, "127.0.0.1:19875")
            .unwrap()
            .unwrap();
        assert_eq!(loaded.node_token.as_deref(), Some("tok-node-0002"));
    }

    #[tokio::test]
    async fn enroll_result_error_reply_does_not_write_token() {
        let tmp = tempfile::tempdir().unwrap();
        let identity = Arc::new(RwLock::new(test_identity()));
        let payload = enroll_result_envelope("", "error");
        assert!(handle_enroll_result(
            &node_enroll_result_topic("gpu-1"),
            &payload,
            &identity,
            tmp.path(),
        )
        .await);
        assert_eq!(identity.read().await.node_token, None);
    }

    #[tokio::test]
    async fn enroll_result_other_topic_is_ignored() {
        let identity = Arc::new(RwLock::new(test_identity()));
        assert!(!handle_enroll_result(
            "acowork/nodes/gpu-1/info",
            &[],
            &identity,
            std::path::Path::new("/tmp"),
        )
        .await);
    }

    // ── ADR-134 first-boot credential gate ─────────────────────────

    #[test]
    fn only_a_tokenless_sent_enroll_waits_for_the_reply() {
        assert!(should_wait_for_enroll_reply(false, true));
        assert!(!should_wait_for_enroll_reply(true, true));
        assert!(!should_wait_for_enroll_reply(false, false));
        assert!(!should_wait_for_enroll_reply(true, false));
    }

    #[tokio::test]
    async fn wait_for_enroll_reply_wakes_on_a_fresh_bump() {
        let (tx, mut rx) = watch::channel(0u64);
        let cursor = *rx.borrow();
        let bump = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            tx.send_modify(|n| *n = n.wrapping_add(1));
        });
        assert!(
            wait_for_enroll_reply(&mut rx, cursor, std::time::Duration::from_secs(2)).await,
            "a bump after the cursor must wake the waiter"
        );
        bump.await.unwrap();
    }

    #[tokio::test]
    async fn wait_for_enroll_reply_times_out_and_ignores_stale_bumps() {
        let (tx, mut rx) = watch::channel(0u64);
        tx.send_modify(|n| *n = n.wrapping_add(1));
        // A bump that happened BEFORE this wait (an earlier session's
        // reply) must not satisfy it.
        let cursor = *rx.borrow();
        assert!(
            !wait_for_enroll_reply(&mut rx, cursor, std::time::Duration::from_millis(30)).await,
            "no fresh reply → bounded wait must time out"
        );
        // Closed channel does not hang either.
        drop(tx);
        assert!(!wait_for_enroll_reply(&mut rx, cursor, std::time::Duration::from_millis(30)).await);
    }
}
