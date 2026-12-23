//! Shared data-plane routing for reverse-proxied Node traffic (ADR-134 §4).
//!
//! `link_mode` on `/api/nodes` and the actual proxy/shell dial decision are
//! the **same function** — a UI that says "local" while the proxy dials a
//! tunnel is a bug waiting to be reported as "the dashboard lies".
//!
//! Fail-closed rule: a non-local node whose advertised endpoint is empty or
//! loopback must never be dialled (that would hit the Gateway's own machine);
//! with no live tunnel the answer is [`NodeDataPlane::Unavailable`].

use super::http_proxy::tunnel_online;
use super::registry::{LinkMode, SharedNodeTunnelRegistry};

/// Reason shown when the tunnel is expected but not up.
pub const REASON_TUNNEL_NOT_ESTABLISHED: &str = "tunnel not established";
/// Reason shown when this Gateway does not accept tunnels at all.
pub const REASON_TUNNEL_DISABLED: &str = "tunnel disabled on this Gateway";

/// How the Gateway should reach one node's `:19900` for this request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeDataPlane {
    /// Forward over the live reverse tunnel.
    Tunnel,
    /// Dial the node's advertised `http_endpoint` (LAN / local).
    Direct,
    /// Do not dial — tunnel required but offline, or advertise unusable.
    Unavailable { reason: &'static str },
}

/// Decide the data-plane path for `node_id`.
///
/// Order (ADR-134 §4):
/// 1. local anchor → [`NodeDataPlane::Direct`] — the Gateway's own node is
///    never reached over a tunnel, and its loopback advertise is correct;
/// 2. live tunnel → [`NodeDataPlane::Tunnel`];
/// 3. non-local with empty / loopback advertise → [`NodeDataPlane::Unavailable`];
/// 4. otherwise → [`NodeDataPlane::Direct`] (true LAN remote).
pub fn resolve_data_plane(
    tunnel_registry: &Option<SharedNodeTunnelRegistry>,
    node_id: &str,
    is_local: bool,
    http_endpoint: Option<&str>,
) -> NodeDataPlane {
    if is_local {
        return NodeDataPlane::Direct;
    }
    if tunnel_online(tunnel_registry, node_id) {
        return NodeDataPlane::Tunnel;
    }
    match http_endpoint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(base) if !endpoint_is_loopback(base) => NodeDataPlane::Direct,
        _ => NodeDataPlane::Unavailable {
            reason: REASON_TUNNEL_NOT_ESTABLISHED,
        },
    }
}

/// True when dialling `endpoint` from the Gateway would hit the Gateway
/// machine itself (classic outbound-node misconfig: default advertise
/// `127.0.0.1`).
pub fn endpoint_is_loopback(endpoint: &str) -> bool {
    let lower = endpoint.to_ascii_lowercase();
    // Strip scheme for a cheap host check without pulling in a URL crate.
    let host_part = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(lower.as_str());
    let host = host_part.split(['/', '?', '#']).next().unwrap_or(host_part);
    // Drop :port / [ipv6]:port
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    if let Some(h) = host.strip_prefix('[') {
        return h.starts_with("::1]");
    }
    let host = host.split(':').next().unwrap_or(host);
    host == "127.0.0.1" || host == "localhost" || host == "::1"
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
    http_endpoint: Option<&str>,
) -> (LinkMode, Option<&'static str>) {
    match resolve_data_plane(tunnel_registry, node_id, is_local, http_endpoint) {
        NodeDataPlane::Tunnel => (LinkMode::Tunnel, None),
        NodeDataPlane::Direct if is_local => (LinkMode::Local, None),
        NodeDataPlane::Direct => (LinkMode::Direct, None),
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
    use crate::adapter::node_tunnel::NodeTunnelRegistry;
    use acowork_core::relay::driver::spawn_driver;
    use std::sync::Arc;
    use tokio_util::compat::TokioAsyncReadCompatExt as _;

    #[test]
    fn loopback_detection() {
        assert!(endpoint_is_loopback("http://127.0.0.1:19900"));
        assert!(endpoint_is_loopback("http://localhost:19900/"));
        assert!(endpoint_is_loopback("http://[::1]:19900"));
        assert!(!endpoint_is_loopback("http://192.168.1.10:19900"));
        assert!(!endpoint_is_loopback("http://node.lan:19900"));
    }

    #[test]
    fn non_local_loopback_fails_closed_without_tunnel() {
        let route = resolve_data_plane(&None, "n1", false, Some("http://127.0.0.1:19900"));
        assert_eq!(
            route,
            NodeDataPlane::Unavailable {
                reason: REASON_TUNNEL_NOT_ESTABLISHED
            }
        );
    }

    #[test]
    fn local_loopback_is_direct() {
        let route = resolve_data_plane(&None, "n1", true, Some("http://127.0.0.1:19900"));
        assert_eq!(route, NodeDataPlane::Direct);
    }

    #[test]
    fn lan_remote_is_direct() {
        let route = resolve_data_plane(&None, "n1", false, Some("http://192.168.1.5:19900"));
        assert_eq!(route, NodeDataPlane::Direct);
    }

    /// A live session beats a loopback advertise, but never beats the local
    /// anchor: the Gateway's own node is dialled directly even if a tunnel
    /// for it happens to be up.
    #[tokio::test]
    async fn live_tunnel_wins_over_loopback_but_not_over_local() {
        let (a, _b) = tokio::io::duplex(1024);
        let (handle, _inbound, task) =
            spawn_driver(a.compat(), yamux::Config::default(), yamux::Mode::Server, 4);
        let reg = Arc::new(NodeTunnelRegistry::new());
        let epoch = reg.next_epoch();
        reg.insert("n1".to_string(), epoch, handle, vec![task]);
        let opt = Some(reg);

        assert_eq!(
            resolve_data_plane(&opt, "n1", false, Some("http://127.0.0.1:19900")),
            NodeDataPlane::Tunnel
        );
        assert_eq!(
            resolve_data_plane(&opt, "n1", true, Some("http://127.0.0.1:19900")),
            NodeDataPlane::Direct,
            "local anchor is never reached over a tunnel"
        );
    }

    /// `/api/nodes` and the dial decision agree, in every branch.
    #[tokio::test]
    async fn link_mode_matches_the_dial_decision() {
        let local =
            resolve_link_mode_strings(&None, true, "n1", true, Some("http://127.0.0.1:19900"));
        assert_eq!(local, (LinkMode::Local, None));

        let lan =
            resolve_link_mode_strings(&None, true, "n1", false, Some("http://192.168.1.5:19900"));
        assert_eq!(lan, (LinkMode::Direct, None));

        let dark =
            resolve_link_mode_strings(&None, true, "n1", false, Some("http://127.0.0.1:19900"));
        assert_eq!(
            dark,
            (LinkMode::Unavailable, Some(REASON_TUNNEL_NOT_ESTABLISHED))
        );

        let off = resolve_link_mode_strings(&None, false, "n1", false, None);
        assert_eq!(off, (LinkMode::Unavailable, Some(REASON_TUNNEL_DISABLED)));
    }
}
