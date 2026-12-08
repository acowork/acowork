//! The node's MQTT command surface (ADR-055 §6.2).
//!
//! One call per inbound `NodeControlCommand`; the answer is the reply
//! envelope the Gateway correlates by `request_id`. The trait exists so
//! the MQTT edge owns transport only — topic shape, decoding, QoS 1
//! duplicate discipline — and never the command semantics.
//!
//! Kept out of this trait: the reply publish and the dedup cache (both
//! belong to the edge), and the retained state publishes a command may
//! trigger (the dispatcher middleware).

use acowork_core::mqtt_proto::{NodeControlCommand, NodeEvent};
use async_trait::async_trait;

#[async_trait]
pub trait NodeControlService: Send + Sync {
    /// Execute one command. `node_token` is the node's Gateway-issued
    /// credential, forwarded to package downloads and spawned Runtimes;
    /// `None` before enrollment.
    async fn handle(
        &self,
        command: &NodeControlCommand,
        node_token: Option<&str>,
    ) -> NodeEvent;
}
