//! Node data-plane reverse tunnel accept side (ADR-134).
//!
//! The Node dials outbound WS to `/node-tunnel`; after the Ed25519 handshake
//! the Gateway keeps a [`registry::TunnelSession`] per node. Stream direction
//! is decided by the stream tag — HTTP is Gateway-opened, MQTT is
//! Node-opened, the control stream is Node-opened.

pub mod accept;
pub mod http_pool;
pub mod http_proxy;
pub mod registry;
pub mod routing;
pub mod stats;

#[cfg(test)]
mod wan_e2e;

pub use accept::{
    MAX_HANDSHAKE_SLOTS, NODE_TUNNEL_PATH, NodeTunnelAcceptState, mount_node_tunnel_route,
};
pub use http_proxy::{proxy_http_via_tunnel, tunnel_error_response, tunnel_online};
pub use registry::{LinkMode, NodeTunnelRegistry, SharedNodeTunnelRegistry, TunnelSession};
pub use routing::{
    NodeDataPlane, endpoint_is_loopback, resolve_data_plane, resolve_link_mode_strings,
};
pub use stats::{CountersSnapshot, TunnelCounters, TunnelStats};

/// The pin table is data — it lives in the model layer; re-exported here
/// because every consumer of it is a tunnel consumer.
pub use crate::model::node_tunnel_pins::NodeTunnelPinStore;
