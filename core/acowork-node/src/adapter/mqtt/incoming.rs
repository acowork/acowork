//! Inbound control-plane message handling: topic routing, envelope
//! decode, QoS 1 duplicate discipline and reply publish.
//!
//! This is the MQTT edge: it owns topic shape, envelope decoding and the
//! QoS 1 reply discipline, and nothing about what a command does.
//! Command execution lives in `control::commands` (moving behind a
//! service trait is the agent_lifecycle step).

use std::sync::Arc;

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope, NodeControlCommand, NodeEvent};
use acowork_core::node::{node_agent_events_topic, node_events_topic};
use prost::Message as _;
use tokio::sync::{Mutex, RwLock};

use crate::control::commands::handle_command;
use crate::middleware::common::request_dedup::RequestDedup;
use crate::control::dispatcher;
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::identity::NodeIdentity;
use crate::state::SharedNodeState;

/// Extract (node_id, Some(instance_id)) from an agent-level control
/// topic or (node_id, None) from a node-level control topic. Returns
/// `None` for topics outside the control family.
///
/// ADR-073: the topic variable under `agents/` is the INSTANCE identity
/// (`nodes/{node}/agents/{instance_id}/control/{cmd}`) and MUST parse
/// as a UUIDv4 — package-id topics are rejected (the UUID validation
/// gate at the command entry will reject them anyway).
pub(crate) fn parse_control_topic(topic: &str, own_node_id: &str) -> Option<(String, Option<String>)> {
    let agent_prefix = format!("acowork/nodes/{own_node_id}/agents/");
    let node_prefix = format!("acowork/nodes/{own_node_id}/control/");
    if let Some(rest) = topic.strip_prefix(&agent_prefix) {
        // rest = {instance_id}/control/{cmd}
        //
        // Routing decision only — we intentionally do NOT validate the
        // UUID shape of `instance_id` here. Doing so would silently
        // drop malformed agent-scoped commands and prevent the
        // handler from emitting an error reply, defeating ADR-073's
        // "reject before any side effect" contract (every handler
        // re-validates `instance_id` via `AgentInstanceId::from_string`
        // before touching FS / process / queue).
        let mut parts = rest.splitn(3, '/');
        let instance_id = parts.next().unwrap_or("");
        let control = parts.next().unwrap_or("");
        if !instance_id.is_empty() && control == "control" {
            return Some((own_node_id.to_string(), Some(instance_id.to_string())));
        }
        return None;
    }
    if topic.strip_prefix(&node_prefix).is_some() {
        return Some((own_node_id.to_string(), None));
    }
    None
}

/// Process one incoming control-plane message.
///
/// QoS 1 duplicate discipline: if the request_id was already handled,
/// re-send the cached reply without re-executing.
pub(crate) async fn handle_incoming(
    own_node_id: &str,
    topic: &str,
    payload: &[u8],
    dedup: &Arc<Mutex<RequestDedup>>,
    state: &SharedNodeState,
    config: &NodeConfig,
    identity: &Arc<RwLock<NodeIdentity>>,
) -> Result<(), NodeError> {
    let Some((topic_node_id, agent_id)) = parse_control_topic(topic, own_node_id) else {
        // Not a control topic (e.g. our own retained publishes echoed
        // back if subscribed broadly) — ignore silently.
        return Ok(());
    };

    let command: NodeControlCommand =
        DataEnvelope::decode(payload)
            .map_err(|e| NodeError::Protocol(format!("Bad NodeControlCommand envelope: {e}")))?
            .payload
            .and_then(|p| match p {
                data_envelope::Payload::NodeControlCommand(cmd) => Some(cmd),
                _ => None,
            })
            .ok_or_else(|| {
                NodeError::Protocol(format!(
                    "Envelope on control topic '{topic}' is not a NodeControlCommand"
                ))
            })?;

    if command.node_id != topic_node_id {
        return Err(NodeError::Protocol(format!(
            "command.node_id '{}' != topic node_id '{}'",
            command.node_id, topic_node_id
        )));
    }

    let request_id = command.request_id.clone();
    if request_id.is_empty() {
        return Err(NodeError::Protocol(
            "NodeControlCommand without request_id".to_string(),
        ));
    }

    // Determine the reply topic BEFORE the dedup check so duplicates
    // are re-sent to the same place.
    let reply_topic = match &agent_id {
        Some(aid) => node_agent_events_topic(own_node_id, aid),
        None => node_events_topic(own_node_id),
    };

    // Take the cached reply out of the dedup lock before publishing:
    // `publish_event` awaits the MQTT dispatcher, so holding the dedup
    // lock across it would stall every later control command if the
    // publish ever blocks (same lock-discipline class as the reaper
    // regression introduced by 261a8f77).
    let cached = {
        let mut d = dedup.lock().await;
        if d.contains(&request_id) {
            d.cached_reply(&request_id).cloned()
        } else {
            None
        }
    };
    if let Some(cached) = cached {
        tracing::debug!(
            request_id = %request_id,
            "Duplicate control command — re-sending cached reply"
        );
        publish_event(reply_topic, cached).await?;
        return Ok(());
    }

    let node_token = identity.read().await.node_token.clone();
    let reply = handle_command(state, config, &command, node_token.as_deref()).await;
    let reply_clone = reply.clone();
    {
        let mut d = dedup.lock().await;
        d.insert(&request_id, reply_clone);
    }
    publish_event(reply_topic, reply).await
}

/// Publish a NodeEvent envelope (QoS 1, non-retained).
///
/// Events are results, not state — retained semantics would make an
/// old result shadow new ones after a Gateway restart.
pub(crate) async fn publish_event(topic: String, event: NodeEvent) -> Result<(), NodeError> {
    // The message callback (sync closure) has no return channel to the
    // owning `NodeMqttClient`, so reply publishes are routed through
    // the process-wide dispatcher: the daemon installs its shared
    // client handle at startup; `publish_event` fails fast (warn log)
    // if it is missing.
    dispatcher::publish(topic, event).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::node::node_agent_control_topic;

    use crate::test_support::TEST_INSTANCE_ID;

    #[test]
    fn control_topic_parsing() {
        assert_eq!(
            parse_control_topic("acowork/nodes/local/control/ping", "local"),
            Some(("local".to_string(), None))
        );
        assert_eq!(
            parse_control_topic(
                &format!("acowork/nodes/local/agents/{TEST_INSTANCE_ID}/control/start"),
                "local"
            ),
            Some(("local".to_string(), Some(TEST_INSTANCE_ID.to_string())))
        );
        // ADR-073: parse_control_topic is a routing decision only.
        // It accepts ANY non-empty `agents/{x}/control/{cmd}` segment;
        // UUID-shape validation is the handler's job (it can then
        // publish an error reply). A package-id topic that lacks the
        // `control` keyword still does not parse.
        assert_eq!(
            parse_control_topic(
                "acowork/nodes/local/agents/com.example/control/start",
                "local"
            ),
            Some(("local".to_string(), Some("com.example".to_string())))
        );
        // Other nodes' topics must not parse for us.
        assert_eq!(parse_control_topic("acowork/nodes/other/control/ping", "local"), None);
        // Non-control topics are ignored.
        assert_eq!(parse_control_topic("acowork/nodes/local/status", "local"), None);
        assert_eq!(parse_control_topic("acowork/nodes/local/info", "local"), None);
    }

    #[test]
    fn control_topic_construction_matches_parsing() {
        let topic = node_agent_control_topic("local", TEST_INSTANCE_ID, "start");
        assert_eq!(
            parse_control_topic(&topic, "local"),
            Some(("local".to_string(), Some(TEST_INSTANCE_ID.to_string())))
        );
    }
}
