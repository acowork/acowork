//! Node enrollment handshake (ADR-055 Phase 5a).

use std::sync::Arc;

use acowork_core::mqtt_proto::{DataEnvelope, NodeEnrollResult, data_envelope};
use prost::Message as _;

use crate::mqtt::client::{GatewayMqttClient, MqttQoS};
use crate::mqtt::enrollment::{
    EnrollmentTokenStore, NodeTokenStore, SharedEnrollmentTokenStore, SharedNodeTokenStore,
    TokenValidation,
};
use crate::mqtt::node_registry::SharedNodeRegistry;

/// Outcome of the enrollment decision (ADR-055 Phase 5a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EnrollDecision {
    /// Accepted; `reuse` is true when the node re-enrolls (its existing
    /// node token is reused). `consume_enrollment_token` is true when
    /// the presented token is a one-time enrollment token that must be
    /// consumed afterwards (false for a pre-issued node token — local-
    /// node path).
    Accept {
        reuse: bool,
        consume_enrollment_token: bool,
    },
    /// Rejected, with the reason surfaced in the `enroll_result`.
    Reject { reason: String },
}

/// Pure read-only enrollment decision.
///
/// 1. When `auth_enabled`, the presented token must be either a valid
///    (known, unexpired, unconsumed) one-time enrollment token — the
///    standard path — OR the node's own long-lived token (pre-issued
///    local-node credential; mirrors the broker CONNECT check).
/// 2. ADR-075 D7: `node_id` is a globally-unique UUID v4, so there is
///    no conflict detection — a node_id that already has a record
///    reuses its token (idempotent re-enrollment), a fresh node_id is
///    accepted and minted on first enrollment.
///
/// All side effects (token consumption, minting, registry write, reply)
/// are performed by the caller after this returns.
pub(super) fn decide_enroll(
    node_id: &str,
    enrollment_token: Option<&str>,
    auth_enabled: bool,
    enrollment_store: Option<&EnrollmentTokenStore>,
    node_store: Option<&NodeTokenStore>,
) -> EnrollDecision {
    let mut consume_enrollment_token = false;
    if auth_enabled {
        let Some(token) = enrollment_token else {
            return EnrollDecision::Reject {
                reason: "enrollment token required (mqtt.auth_enabled)".to_string(),
            };
        };
        // The token is checked *for this node*: one minted by the pairing
        // flow is bound to the node_id the phone scanned and must not
        // enroll anything else.
        let valid_enrollment = enrollment_store.map(|s| s.validate_token_for(token, node_id))
            == Some(TokenValidation::Valid);
        let valid_node_token = node_store
            .map(|s| s.node_token_matches(node_id, token))
            .unwrap_or(false);
        if valid_enrollment {
            consume_enrollment_token = true;
        } else if !valid_node_token {
            let reason = match enrollment_store.map(|s| s.validate_token_for(token, node_id)) {
                Some(TokenValidation::Expired) => "enrollment token expired",
                Some(TokenValidation::Consumed) => "enrollment token already used",
                Some(TokenValidation::WrongNode) => "enrollment token was issued for another node",
                Some(TokenValidation::Unknown) | None => "unknown enrollment token",
                Some(TokenValidation::Valid) => unreachable!(),
            };
            return EnrollDecision::Reject {
                reason: reason.to_string(),
            };
        }
    }
    // ADR-075 D7: UUID node_ids are globally unique — no conflict
    // detection. A node_id that already has a record reuses its token;
    // a fresh node_id is accepted and minted on first enrollment.
    EnrollDecision::Accept {
        reuse: node_store
            .map(|s| s.get(node_id).is_some())
            .unwrap_or(false),
        consume_enrollment_token,
    }
}

/// Parsed fields from a `DataEnvelope<NodeEnroll>` (ADR-055 / ADR-134).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedEnroll {
    /// Optional one-time enrollment token (or re-presented node token).
    pub enrollment_token: Option<String>,
    /// ADR-134: optional Ed25519 device pubkey (URL-safe base64).
    pub device_pubkey: Option<String>,
}

/// Parse a `DataEnvelope<NodeEnroll>` payload and enforce
/// topic/payload consistency: the payload's node_id must equal the
/// topic's node_id (otherwise a node could register a peer's identity).
pub(super) fn parse_enroll_payload(
    payload: &[u8],
    topic_node_id: &str,
) -> Result<ParsedEnroll, String> {
    let envelope = DataEnvelope::decode(payload).map_err(|e| format!("bad DataEnvelope: {e}"))?;
    let enroll = match envelope.payload {
        Some(data_envelope::Payload::NodeEnroll(enroll)) => enroll,
        _ => return Err("payload is not a NodeEnroll envelope".to_string()),
    };
    if enroll.node_id != topic_node_id {
        return Err(format!(
            "payload node_id '{}' does not match topic node_id '{}'",
            enroll.node_id, topic_node_id
        ));
    }
    let enrollment_token = if enroll.enrollment_token.is_empty() {
        None
    } else {
        Some(enroll.enrollment_token)
    };
    let device_pubkey = if enroll.device_pubkey.is_empty() {
        None
    } else {
        Some(enroll.device_pubkey)
    };
    Ok(ParsedEnroll {
        enrollment_token,
        device_pubkey,
    })
}

/// ADR-134: bind the enroll `device_pubkey` to the pin table.
///
/// Enroll is where the pin is **written** when it is missing, and where it is
/// **checked** when it exists (ADR-134 §5.2: "LAN 上已 enroll、后改走隧道：
/// Hello 的 pubkey 必须等于 enroll 时登记的值"). Pinning only on the first
/// Hello left a hole: a node enrolled on the LAN had no recorded key, so
/// whoever connected first could pin any key and then pass this very check.
///
/// - Key presented, no pin yet → pin it, accept.
/// - Key presented, pin exists → must match, or the key was swapped.
/// - No key presented, pin exists → reject (omitting the field must not be
///   a way around the pin).
/// - Pin store unavailable → skip (the accept path already disabled tunnels).
pub(super) fn check_device_pubkey_pin(
    node_id: &str,
    device_pubkey: Option<&str>,
    pins: Option<&crate::adapter::node_tunnel::NodeTunnelPinStore>,
) -> Result<(), String> {
    let Some(store) = pins else {
        return Ok(());
    };
    let Some(presented) = device_pubkey.filter(|p| !p.is_empty()) else {
        return match store.get(node_id) {
            Some(_) => Err(acowork_core::node_tunnel::proto::REASON_PUBKEY_MISMATCH.into()),
            None => Ok(()),
        };
    };
    store.tofu_pin(node_id, presented).map(|_| ())
}

/// Process an enrollment request end-to-end: validate → mint/reuse
/// node token → record in NodeRegistry → reply `enroll_result`.
///
/// Runs on the tokio runtime; the std mutex guards (non-Send) are
/// scoped so they never live across an await.
#[allow(clippy::too_many_arguments)]
pub(super) async fn process_enroll_message(
    payload: Vec<u8>,
    node_id: String,
    node_registry: SharedNodeRegistry,
    mqtt_client: Option<Arc<GatewayMqttClient>>,
    enrollment_tokens: Option<SharedEnrollmentTokenStore>,
    node_tokens: Option<SharedNodeTokenStore>,
    node_owners: Option<crate::startup::ownership::SharedOwnershipStore>,
    auth_enabled: bool,
    default_owner: Option<String>,
    node_tunnel_pins: Option<Arc<crate::adapter::node_tunnel::NodeTunnelPinStore>>,
) {
    let parsed = match parse_enroll_payload(&payload, &node_id) {
        Ok(ok) => ok,
        Err(error) => {
            tracing::warn!(node_id = %node_id, error = %error, "dropping malformed enroll message");
            return;
        }
    };
    let enrollment_token = parsed.enrollment_token;

    // Read-only decision; both guards drop before any await below
    // (std::sync::MutexGuard is not Send, so it cannot cross a
    // tokio::spawn boundary or an await point).
    let decision = {
        let enroll_guard = enrollment_tokens
            .as_ref()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()));
        let node_guard = node_tokens
            .as_ref()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()));
        decide_enroll(
            &node_id,
            enrollment_token.as_deref(),
            auth_enabled,
            enroll_guard.as_deref(),
            node_guard.as_deref(),
        )
    };

    match decision {
        EnrollDecision::Reject { reason } => {
            tracing::warn!(node_id = %node_id, reason = %reason, "Enrollment rejected");
            publish_enroll_result(
                &mqtt_client,
                NodeEnrollResult {
                    node_id,
                    node_token: String::new(),
                    status: "rejected".to_string(),
                    message: reason,
                },
            )
            .await;
        }
        EnrollDecision::Accept {
            reuse,
            consume_enrollment_token,
        } => {
            // ADR-134 §5.2: bind the device key at enrollment — a node that
            // enrolled over the LAN is pinned before it ever opens a tunnel,
            // so a later tunnel Hello cannot silently swap the key. Runs only
            // for an *accepted* enroll: otherwise an unauthorized caller could
            // squat a node_id's pin before the real machine enrolls. It also
            // runs before the one-time token is consumed, so a rejected key
            // does not burn the operator's token.
            if let Err(reason) = check_device_pubkey_pin(
                &node_id,
                parsed.device_pubkey.as_deref(),
                node_tunnel_pins.as_deref(),
            ) {
                tracing::warn!(node_id = %node_id, reason = %reason, "Enrollment rejected (device pubkey)");
                publish_enroll_result(
                    &mqtt_client,
                    NodeEnrollResult {
                        node_id,
                        node_token: String::new(),
                        status: "rejected".to_string(),
                        message: reason,
                    },
                )
                .await;
                return;
            }

            // Consume the one-time enrollment token when the decision
            // says so (a pre-issued node token is long-lived and is
            // left untouched). Validation ran under the same mutex
            // scope above, so a failure here means concurrent use.
            if auth_enabled && consume_enrollment_token {
                let consumed = match (enrollment_token.as_deref(), enrollment_tokens.as_ref()) {
                    (Some(token), Some(store)) => store
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .consume_token(token, &node_id),
                    _ => false,
                };
                if !consumed {
                    tracing::warn!(node_id = %node_id, "enrollment token consumption failed");
                    publish_enroll_result(
                        &mqtt_client,
                        NodeEnrollResult {
                            node_id,
                            node_token: String::new(),
                            status: "rejected".to_string(),
                            message: "enrollment token already used".to_string(),
                        },
                    )
                    .await;
                    return;
                }
            }

            // ADR-087 D2: bind the enrollment token's creator as the
            // node owner (first enrollment wins — `put_if_absent` keeps
            // a re-enroll from changing the owner). Tokens with no
            // creator (CLI-issued, Gateway-spawned local node before an
            // admin existed) fall back to the default owner, so no
            // enroll path mints an ownerless node when an admin exists.
            //
            // Deliberately NOT gated on `consume_enrollment_token`. That
            // guard made attribution a side effect of broker auth: with
            // `[mqtt] auth_enabled = false` (the single-machine default)
            // `decide_enroll` never consumes a token, so every node
            // enrolled through this path stayed ownerless — and
            // `can_view` is fail-closed on a missing row (ADR-087 D7).
            // The device was online, registered, and republishing its
            // readiness subsystem, yet absent from `GET /api/nodes` for
            // every non-admin caller, with nothing logged. Attribution
            // is a product decision, so it runs whenever an enroll was
            // accepted.
            if let Some(owners) = node_owners.as_ref() {
                let presented = enrollment_token.as_deref().filter(|t| !t.is_empty());
                let owner = presented
                    .and_then(|token| {
                        enrollment_tokens.as_ref().and_then(|store| {
                            store
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .token_owner(token)
                        })
                    })
                    .or_else(|| default_owner.clone());
                match owner {
                    Some(owner) => {
                        owners
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .put_if_absent(
                                &node_id,
                                crate::startup::ownership::OwnerRecord::new(Some(owner)),
                            );
                    }
                    // Ownerless is correct only in Local mode, where no
                    // account exists to attribute to and the machine is
                    // the owner. A token that was actually presented but
                    // resolves to nobody is the silent case worth
                    // naming: the symptom is a device that is online and
                    // invisible.
                    None if presented.is_some() => {
                        tracing::warn!(
                            node_id = %node_id,
                            "enrolled node could not be attributed (token creator unknown, no default owner) — non-admin callers will not see it until it is claimed"
                        );
                    }
                    None => {
                        tracing::debug!(
                            node_id = %node_id,
                            "enrolled node left ownerless (Local mode semantics)"
                        );
                    }
                }
            }

            let node_token = match node_tokens.as_ref() {
                Some(store) => store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .upsert(&node_id),
                // No store wired (unit tests): mint a one-off token so
                // the handshake still completes with a usable credential.
                None => crate::mqtt::enrollment::generate_token(),
            };

            // Registry write is a tokio RwLock — safe to await here;
            // the std mutex guards above are already dropped.
            node_registry
                .write()
                .await
                .set_node_token(&node_id, node_token.clone());

            if reuse {
                tracing::debug!(node_id = %node_id, "Node enroll reuse (already enrolled)");
            } else {
                tracing::info!(node_id = %node_id, reuse, "Node enrolled");
            }
            publish_enroll_result(
                &mqtt_client,
                NodeEnrollResult {
                    node_id,
                    node_token,
                    status: "ok".to_string(),
                    message: String::new(),
                },
            )
            .await;
        }
    }
}

/// Publish an `enroll_result` reply on `acowork/nodes/{id}/enroll_result`
/// (QoS 1, not retained — the reply is per-request). No-op without a
/// client (tests / broker-less dispatch).
pub(super) async fn publish_enroll_result(
    mqtt_client: &Option<Arc<GatewayMqttClient>>,
    result: NodeEnrollResult,
) {
    let Some(client) = mqtt_client else { return };
    let node_id = result.node_id.clone();
    let topic = acowork_core::node::node_enroll_result_topic(&node_id);
    let envelope = DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::NodeEnrollResult(result)),
    };
    if let Err(e) = client
        .publish_envelope(&topic, &envelope, MqttQoS::AtLeastOnce, false)
        .await
    {
        tracing::warn!(node_id = %node_id, error = %e, "failed to publish enroll result");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mqtt::enrollment::{EnrollmentTokenStore, NodeTokenStore};
    use acowork_core::mqtt_proto::{DataEnvelope, data_envelope};

    fn temp_test_dir(name: &str) -> std::path::PathBuf {
        let dir = crate::test_support::unique_temp_dir(format!("dispatch-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn enroll_payload(node_id: &str, token: Option<&str>) -> Vec<u8> {
        let enroll = acowork_core::mqtt_proto::NodeEnroll {
            node_id: node_id.to_string(),
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            node_version: "0.1.0".to_string(),
            protocol_version: 1,
            capabilities: vec![],
            enrollment_token: token.unwrap_or("").to_string(),
            device_pubkey: String::new(),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeEnroll(enroll)),
        };
        prost::Message::encode_to_vec(&envelope)
    }
    #[test]
    fn parse_enroll_payload_enforces_topic_consistency() {
        let payload = enroll_payload("gpu-1", Some("tok-1"));
        let parsed = parse_enroll_payload(&payload, "gpu-1").expect("valid enroll parses");
        assert_eq!(parsed.enrollment_token.as_deref(), Some("tok-1"));
        assert!(parsed.device_pubkey.is_none());

        // Topic/payload node_id mismatch must be rejected (a node
        // cannot enroll under a peer's node_id via the topic).
        assert!(parse_enroll_payload(&payload, "other-node").is_err());

        // Empty enrollment token is normalized to None.
        let no_token = enroll_payload("gpu-1", None);
        let parsed = parse_enroll_payload(&no_token, "gpu-1").expect("token-less enroll parses");
        assert!(parsed.enrollment_token.is_none());

        // Non-NodeEnroll envelope payloads are rejected.
        let info = acowork_core::mqtt_proto::NodeInfo {
            node_id: "gpu-1".to_string(),
            hostname: "h".to_string(),
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            node_version: "0.1.0".to_string(),
            protocol_version: 1,
            capabilities: vec![],
            max_agents: 16,
            agent_count: 0,
            http_endpoint: "http://127.0.0.1:19900".to_string(),
            node_name: "gpu-1".to_string(),
            ..Default::default()
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeInfo(info)),
        };
        assert!(parse_enroll_payload(&prost::Message::encode_to_vec(&envelope), "gpu-1").is_err());
    }

    #[test]
    fn check_device_pubkey_pin_rejects_mismatch() {
        let dir = temp_test_dir("enroll-pin");
        let pins = crate::adapter::node_tunnel::NodeTunnelPinStore::load_or_empty(
            dir.join("node_tunnel_pins.json"),
        )
        .unwrap();
        pins.tofu_pin("gpu-1", "pinned-key").unwrap();
        assert!(check_device_pubkey_pin("gpu-1", Some("pinned-key"), Some(&pins)).is_ok());
        assert!(check_device_pubkey_pin("gpu-1", Some("other-key"), Some(&pins)).is_err());
        assert!(check_device_pubkey_pin("gpu-1", None, Some(&pins)).is_err());
        assert!(check_device_pubkey_pin("gpu-2", Some("new-key"), Some(&pins)).is_ok());
        // §5.2: the enroll-time key becomes the pin, so a later tunnel Hello
        // (or a second enroll) cannot swap it.
        assert_eq!(pins.get("gpu-2").as_deref(), Some("new-key"));
        assert!(check_device_pubkey_pin("gpu-2", Some("swapped"), Some(&pins)).is_err());
        assert!(check_device_pubkey_pin("gpu-2", None, Some(&pins)).is_err());
    }

    #[test]
    fn decide_enroll_accepts_fresh_node_without_token_when_auth_disabled() {
        let dir = temp_test_dir("decide-fresh");
        let enrollment = EnrollmentTokenStore::load(&dir);
        let node_store = NodeTokenStore::load(&dir);
        let decision = decide_enroll("gpu-1", None, false, Some(&enrollment), Some(&node_store));
        assert_eq!(
            decision,
            EnrollDecision::Accept {
                reuse: false,
                consume_enrollment_token: false,
            }
        );
    }
    #[test]
    fn decide_enroll_accepts_preissued_node_token_without_consuming() {
        // A node presenting its own long-lived node token (rather than a
        // one-time enrollment token) must be accepted without consuming
        // it. ADR-075 D7 removed the Gateway-side pre-issuing placeholder,
        // but the branch it exercises is still reachable (a re-enrolling
        // node that already holds its credential).
        let dir = temp_test_dir("decide-preissued");
        let enrollment = EnrollmentTokenStore::load(&dir);
        let mut node_store = NodeTokenStore::load(&dir);
        let preissued = node_store.upsert("local");

        let decision = decide_enroll(
            "local",
            Some(&preissued),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert_eq!(
            decision,
            EnrollDecision::Accept {
                reuse: true,
                consume_enrollment_token: false,
            }
        );
    }
    #[test]
    fn decide_enroll_requires_token_when_auth_enabled() {
        let dir = temp_test_dir("decide-token-required");
        let enrollment = EnrollmentTokenStore::load(&dir);
        let node_store = NodeTokenStore::load(&dir);
        let decision = decide_enroll("gpu-1", None, true, Some(&enrollment), Some(&node_store));
        assert!(matches!(
            decision,
            EnrollDecision::Reject { reason } if reason.contains("required")
        ));
    }
    #[test]
    fn decide_enroll_valid_unknown_consumed_expired_tokens() {
        let dir = temp_test_dir("decide-token-states");
        let mut enrollment = EnrollmentTokenStore::load(&dir);
        let node_store = NodeTokenStore::load(&dir);

        // Valid token → accept.
        let valid = enrollment.create_token(std::time::Duration::from_secs(3600), None);
        let decision = decide_enroll(
            "gpu-1",
            Some(&valid),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert_eq!(
            decision,
            EnrollDecision::Accept {
                reuse: false,
                consume_enrollment_token: true,
            }
        );

        // Unknown token → reject.
        let decision = decide_enroll(
            "gpu-1",
            Some("not-a-real-token"),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert!(matches!(
            decision,
            EnrollDecision::Reject { reason } if reason.contains("unknown")
        ));

        // Consumed token → reject.
        assert!(enrollment.consume_token(&valid, "gpu-1"));
        let decision = decide_enroll(
            "gpu-1",
            Some(&valid),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert!(matches!(
            decision,
            EnrollDecision::Reject { reason } if reason.contains("already used")
        ));

        // Expired token (ttl = 0 → expires_at == now) → reject.
        let expired = enrollment.create_token(std::time::Duration::ZERO, None);
        let decision = decide_enroll(
            "gpu-1",
            Some(&expired),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert!(matches!(
            decision,
            EnrollDecision::Reject { reason } if reason.contains("expired")
        ));
    }

    /// The pairing flow mints for one node: the token it hands the node
    /// must enroll that node and be refused for any other.
    #[test]
    fn decide_enroll_enforces_the_token_node_binding() {
        let dir = temp_test_dir("decide-bound");
        let mut enrollment = EnrollmentTokenStore::load(&dir);
        let node_store = NodeTokenStore::load(&dir);
        let bound =
            enrollment.create_bound_token(std::time::Duration::from_secs(3600), None, "gpu-1");

        let decision = decide_enroll(
            "gpu-2",
            Some(&bound),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert!(
            matches!(&decision, EnrollDecision::Reject { reason } if reason.contains("another node")),
            "a token minted for gpu-1 must not enroll gpu-2, got {decision:?}"
        );

        let decision = decide_enroll(
            "gpu-1",
            Some(&bound),
            true,
            Some(&enrollment),
            Some(&node_store),
        );
        assert_eq!(
            decision,
            EnrollDecision::Accept {
                reuse: false,
                consume_enrollment_token: true,
            },
            "the named node still redeems it"
        );
    }

    #[test]
    fn decide_enroll_reuses_token_for_re_enrolled_node() {
        // ADR-075 D7: no conflict detection — a node_id that already
        // has a record reuses its token (idempotent re-enrollment,
        // e.g. after a Gateway restart).
        let dir = temp_test_dir("decide-uid");
        let enrollment = EnrollmentTokenStore::load(&dir);
        let mut node_store = NodeTokenStore::load(&dir);
        node_store.upsert("gpu-1");

        // Re-enrollment → reuse (idempotent).
        let decision = decide_enroll("gpu-1", None, false, Some(&enrollment), Some(&node_store));
        assert_eq!(
            decision,
            EnrollDecision::Accept {
                reuse: true,
                consume_enrollment_token: false,
            }
        );
    }
}
