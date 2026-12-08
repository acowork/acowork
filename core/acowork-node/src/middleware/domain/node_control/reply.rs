//! The reply envelope every command handler answers with (ADR-055 §6.2).
//!
//! `node_id` and `request_id` are echoed verbatim; a handler chooses only
//! the status vocabulary and the message. Keeping the echo in one place is
//! what makes the per-command modules interchangeable.

use acowork_core::mqtt_proto::{NodeControlCommand, NodeEvent};

pub(super) struct Reply {
    pub node_id: String,
    pub request_id: String,
}

impl Reply {
    pub fn new(command: &NodeControlCommand) -> Self {
        Self {
            node_id: command.node_id.clone(),
            request_id: command.request_id.clone(),
        }
    }

    /// Plain reply.
    pub fn msg(&self, status: &str, message: String) -> NodeEvent {
        NodeEvent {
            node_id: self.node_id.clone(),
            request_id: self.request_id.clone(),
            status: status.to_string(),
            message,
            result_json: None,
        }
    }

    /// Structured-result reply (publish prepare/build and `ensure_agents`
    /// carry a JSON payload for the Gateway to re-parse).
    pub fn json(&self, status: &str, message: String, result_json: String) -> NodeEvent {
        NodeEvent {
            node_id: self.node_id.clone(),
            request_id: self.request_id.clone(),
            status: status.to_string(),
            message,
            result_json: Some(result_json),
        }
    }
}