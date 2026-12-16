//! The NodeInfo projection (ADR-055 §6.3, ADR-113).
//!
//! Pure mapping from the node's identity + config + live advertise host to
//! the retained snapshot the Gateway's NodeRegistry renders. No IO, no
//! publishing — the daemon and the rename route both build it here so the
//! two can never disagree about what a node announces.

use acowork_core::mqtt_proto::NodeInfo;
use acowork_core::node::NODE_PROTOCOL_VERSION;

use crate::model::config::{system_hostname, NodeConfig};
use crate::model::identity::NodeIdentity;

/// Build the NodeInfo snapshot published on the retained info topic.
///
/// `advertise_host` is the *live* public host (§6.3.3): the configured
/// `advertise_host`, or — when `advertise_host_auto` is set — the LAN
/// IP detected at connect time / heartbeat. Pass the value held in
/// `state.live_advertise_host`.
pub fn build_node_info(
    identity: &NodeIdentity,
    config: &NodeConfig,
    advertise_host: &str,
    agent_count: u32,
) -> NodeInfo {
    NodeInfo {
        node_id: identity.node_id.clone(),
        node_name: identity.node_name.clone(),
        // ADR-113: no `gateway_managed` field. NodeInfo describes a node,
        // never the process that launched it.
        hostname: system_hostname(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        node_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: NODE_PROTOCOL_VERSION,
        // Grows over the ADR-055 phases. Phase 2a: control plane only.
        // ADR-130: `shell` is announced only when the channel is actually
        // served — the Gateway greys the icon out on a node without it
        // (`shell_access: node_unsupported`) instead of handing the user a
        // route that answers 409. These two must read the SAME config field
        // (asserted in the tests below).
        capabilities: if config.shell_enabled {
            vec!["control_plane".to_string(), "shell".to_string()]
        } else {
            vec!["control_plane".to_string()]
        },
        max_agents: config.max_agents,
        agent_count,
        // ADR-055 §6.3 / L7-1: the reverse-proxy base URL the Gateway
        // uses to reach node-local HTTP services (fs_browse).
        http_endpoint: config.proxy_advertise_endpoint_for(advertise_host),
        // Display-only platform detail (see the proto field comments). The
        // desktop node has no single honest "OS version" to report —
        // `uname -r` is a kernel string, COMPUTERNAME is a hostname — so it
        // reports none and the UI shows only `os/arch`. The Android node
        // fills both from system properties.
        os_version: String::new(),
        device_model: String::new(),
    }
}
