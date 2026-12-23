//! Tunnel-side view of the node data plane (ADR-134 §4).
//!
//! The *policy* — local anchor, live tunnel, advertised endpoint, fail-closed
//! on a loopback advertise — is domain code and lives in
//! [`crate::middleware::domain::mqtt_control::node_transport`]. What stays
//! here is the one fact only this adapter owns: whether a tunnel stream is
//! currently open for a node.
//!
//! `link_mode` on `/api/nodes` and the actual proxy/shell dial decision are
//! therefore the same function — a UI that says "local" while the proxy dials
//! a tunnel is a bug waiting to be reported as "the dashboard lies".

use super::http_proxy::tunnel_online;
use super::registry::{LinkMode, SharedNodeTunnelRegistry};
use crate::service::node_transport::{
    NodeDataPlane, REASON_TUNNEL_DISABLED, PlaneFacts, decide_plane,
};

/// Decide the data-plane path for `node_id` from the tunnel registry.
///
/// Convenience for callers that already hold the registry; the transport
/// service ([`crate::service::NodeTransportService::plane`]) reads the node
/// record once and answers the same question, and HTTP callers should use it.
pub fn resolve_data_plane(
    tunnel_registry: &Option<SharedNodeTunnelRegistry>,
    node_id: &str,
    is_local: bool,
    online: bool,
    http_endpoint: Option<&str>,
) -> NodeDataPlane {
    decide_plane(PlaneFacts {
        is_local,
        tunnel_open: tunnel_online(tunnel_registry, node_id),
        online,
        advertised: http_endpoint,
    })
}

/// `/api/nodes` link mode + optional reason, derived from the same decision as
/// [`resolve_data_plane`]. `tunnel_enabled` only refines the *reason*: a node
/// that cannot be reached either way reads "disabled" vs "not established"
/// instead of silently timing out.
pub fn resolve_link_mode_strings(
    tunnel_registry: &Option<SharedNodeTunnelRegistry>,
    tunnel_enabled: bool,
    node_id: &str,
    is_local: bool,
    online: bool,
    http_endpoint: Option<&str>,
) -> (LinkMode, Option<&'static str>) {
    match resolve_data_plane(
        tunnel_registry,
        node_id,
        is_local,
        online,
        http_endpoint,
    ) {
        NodeDataPlane::Tunnel => (LinkMode::Tunnel, None),
        NodeDataPlane::Direct { .. } if is_local => (LinkMode::Local, None),
        NodeDataPlane::Direct { .. } => (LinkMode::Direct, None),
        NodeDataPlane::Unavailable { reason } => (
            LinkMode::Unavailable,
            Some(if tunnel_enabled {
                reason
            } else {
                REASON_TUNNEL_DISABLED
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::node_transport::REASON_TUNNEL_NOT_ESTABLISHED;

    #[test]
    fn non_local_loopback_fails_closed_without_tunnel() {
        assert_eq!(
            resolve_data_plane(&None, "n1", false, true, Some("http://127.0.0.1:19900")),
            NodeDataPlane::Unavailable {
                reason: REASON_TUNNEL_NOT_ESTABLISHED
            }
        );
    }

    #[test]
    fn link_mode_reason_distinguishes_a_disabled_gateway() {
        let (mode, reason) = resolve_link_mode_strings(
            &None,
            false,
            "n1",
            false,
            true,
            Some("http://127.0.0.1:19900"),
        );
        assert_eq!(mode, LinkMode::Unavailable);
        assert_eq!(reason, Some(REASON_TUNNEL_DISABLED));
    }
}
