//! Node data-plane policy (ADR-133 / ADR-134 §4, §5.6).
//!
//! Two symmetric questions, one module:
//!
//! - **Gateway → Node**: which route reaches this node's HTTP surface right
//!   now (reverse tunnel, advertised endpoint, or none)?
//! - **Node → Gateway**: which URL must a node dial back to fetch a package
//!   it was told to install?
//!
//! Both answers are *pure*: the caller supplies the facts (is this the local
//! anchor, is a tunnel stream open, is the node online, what did it
//! advertise) and this module decides. That is what keeps the `/api/nodes`
//! link-mode label, the reverse proxies and the install dispatch telling the
//! same story — a decision that lives next to the yamux registry can only be
//! re-implemented by every other caller, and each re-implementation is a
//! relay-mode bug waiting to be filed.
//!
//! The transports themselves (yamux tunnel streams, reqwest to the advertised
//! endpoint, the node token) are NOT here — see
//! [`crate::service::NodeTransportService`].

use std::time::Duration;

/// Reason shown when a tunnel is expected but no stream is open.
pub const REASON_TUNNEL_NOT_ESTABLISHED: &str = "tunnel not established";
/// Reason shown when this Gateway does not accept tunnels at all.
pub const REASON_TUNNEL_DISABLED: &str = "tunnel disabled on this Gateway";
/// Reason shown when the registry has no live record for the node.
pub const REASON_NODE_OFFLINE: &str = "node is offline";
/// Reason shown when the node advertised nothing we can dial.
pub const REASON_NO_ENDPOINT: &str = "node advertises no dialable HTTP endpoint";
/// Reason shown when the node id is not in the registry at all.
pub const REASON_UNKNOWN_NODE: &str = "unknown node";

/// Upper bound on a buffered node answer. Every caller of the buffered
/// transport reads a control-plane JSON document; an unbounded read would
/// let one misbehaving node make the Gateway allocate without limit.
pub const MAX_NODE_BODY: usize = 32 * 1024 * 1024;

/// Connect budget for a direct node dial.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Total budget for one buffered node call when the caller has no tighter
/// number. A control-plane call that needs longer than this is a bug, not a
/// slow node.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// How the Gateway reaches one node's HTTP surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeDataPlane {
    /// Forward over the live reverse tunnel (ADR-134).
    Tunnel,
    /// Dial the node's advertised `http_endpoint` (LAN / local loopback).
    /// The endpoint is carried so a caller never has to look it up twice.
    Direct { endpoint: String },
    /// Do not dial — tunnel required but offline, or advertise unusable.
    Unavailable { reason: &'static str },
}

impl NodeDataPlane {
    /// True when the reverse tunnel is the route.
    pub fn is_tunnel(&self) -> bool {
        matches!(self, Self::Tunnel)
    }
}

/// What the caller knows about one node, gathered once.
#[derive(Debug, Clone, Copy)]
pub struct PlaneFacts<'a> {
    /// This is the node anchored on the Gateway's own machine (ADR-113).
    pub is_local: bool,
    /// A tunnel stream is open for this node right now.
    pub tunnel_open: bool,
    /// The registry says the node is online.
    pub online: bool,
    /// The `http_endpoint` the node advertised (private IPs included).
    pub advertised: Option<&'a str>,
}

/// Decide the data-plane route (order = ADR-134 §4).
///
/// 1. no record and no tunnel → [`NodeDataPlane::Unavailable`];
/// 2. the local anchor is **never** reached over a tunnel — its loopback
///    advertise is correct and cheaper;
/// 3. a live tunnel wins over any advertise (that is the whole point of
///    ADR-134: the advertised address is the node's private IP);
/// 4. an offline node is not dialled even when a stale advertise survives in
///    the retained snapshot;
/// 5. fail-closed: a non-local node whose advertise is empty or loopback
///    must not be dialled — that would hit the Gateway's own machine.
pub fn decide_plane(facts: PlaneFacts<'_>) -> NodeDataPlane {
    let advertised = facts
        .advertised
        .map(str::trim)
        .filter(|endpoint| !endpoint.is_empty());

    if !facts.online && !facts.tunnel_open {
        return NodeDataPlane::Unavailable {
            reason: REASON_NODE_OFFLINE,
        };
    }
    if facts.is_local {
        return match advertised {
            Some(endpoint) => NodeDataPlane::Direct {
                endpoint: endpoint.to_string(),
            },
            None => NodeDataPlane::Unavailable {
                reason: REASON_NO_ENDPOINT,
            },
        };
    }
    if facts.tunnel_open {
        return NodeDataPlane::Tunnel;
    }
    match advertised {
        Some(endpoint) if !endpoint_is_loopback(endpoint) => NodeDataPlane::Direct {
            endpoint: endpoint.to_string(),
        },
        // Either nothing to dial, or a loopback advertise that would dial
        // this machine — in both cases the tunnel is the only correct route.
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

/// The host a node must dial for a Gateway-hosted package download
/// (ADR-055 D3): the local node dials the HTTP bind host (loopback-bound, so
/// a LAN advertise would fail against a 127.0.0.1-only listener), every other
/// node the advertise host.
pub fn dispatch_url_host<'a>(
    local_node_id: Option<&str>,
    node_id: &str,
    http_host: &'a str,
    advertise_host: &'a str,
) -> &'a str {
    if Some(node_id) == local_node_id {
        acowork_core::addr::connect_host(http_host)
    } else {
        advertise_host
    }
}

/// The Gateway's own package-download route (`GET /api/packages/{id}/download`).
fn package_download_path(agent_id: &str) -> String {
    format!("/api/packages/{agent_id}/download")
}

/// Absolute URL: a node that can route to the Gateway dials its advertised
/// address. The port is the Gateway's real HTTP port, so a non-default
/// `http.port` still works.
pub fn direct_package_download_url(agent_id: &str, gateway_host: &str, http_port: u16) -> String {
    format!(
        "http://{gateway_host}:{http_port}{}",
        package_download_path(agent_id)
    )
}

/// Where a target node must fetch a package from (ADR-055 §3.2, ADR-134 §5.6).
///
/// The shape follows the route the Gateway has to that node:
///
/// - **Direct**: the absolute URL above — the node can dial it.
/// - **Tunnel** (relay mode): a **bridge-relative path**. The node resolves
///   it against its own tunnel bridge (`127.0.0.1:<bridge>`), the only route
///   to the Gateway that exists when the Gateway sits behind NAT and the node
///   dials out through a relay. An absolute URL there points at an address the
///   node cannot route to, and the install fails on the download step — the
///   exact failure this rule removes.
///
/// A caller with no tunnel knowledge at all (the CLI, a separate process with
/// no registry) calls [`direct_package_download_url`] instead of pretending
/// the answer is "no tunnel".
pub fn package_download_target(
    plane: &NodeDataPlane,
    agent_id: &str,
    gateway_host: &str,
    http_port: u16,
) -> String {
    match plane {
        NodeDataPlane::Tunnel => package_download_path(agent_id),
        NodeDataPlane::Direct { .. } | NodeDataPlane::Unavailable { .. } => {
            direct_package_download_url(agent_id, gateway_host, http_port)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(online: bool, tunnel_open: bool, advertised: Option<&str>) -> PlaneFacts<'_> {
        PlaneFacts {
            is_local: false,
            tunnel_open,
            online,
            advertised,
        }
    }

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
        assert_eq!(
            decide_plane(facts(true, false, Some("http://127.0.0.1:19900"))),
            NodeDataPlane::Unavailable {
                reason: REASON_TUNNEL_NOT_ESTABLISHED
            }
        );
    }

    #[test]
    fn an_open_tunnel_beats_a_private_advertise() {
        // The relay-mode case that broke rename / fs-browse / lsp-admin:
        // advertise is the node's LAN IP, the tunnel is the only route.
        assert_eq!(
            decide_plane(facts(true, true, Some("http://192.168.3.67:19900"))),
            NodeDataPlane::Tunnel
        );
    }

    #[test]
    fn local_advertise_wins_over_a_tunnel_and_keeps_loopback() {
        let mut plane = facts(true, false, Some("http://127.0.0.1:19900"));
        plane.is_local = true;
        assert_eq!(
            decide_plane(plane),
            NodeDataPlane::Direct {
                endpoint: "http://127.0.0.1:19900".into()
            }
        );
    }

    #[test]
    fn lan_remote_is_direct_and_carries_the_endpoint() {
        assert_eq!(
            decide_plane(facts(true, false, Some("http://192.168.1.5:19900"))),
            NodeDataPlane::Direct {
                endpoint: "http://192.168.1.5:19900".into()
            }
        );
    }

    #[test]
    fn an_offline_node_is_not_dialled_even_with_a_stale_advertise() {
        assert_eq!(
            decide_plane(facts(false, false, Some("http://192.168.1.5:19900"))),
            NodeDataPlane::Unavailable {
                reason: REASON_NODE_OFFLINE
            }
        );
    }

    #[test]
    fn a_live_tunnel_covers_a_missed_lwt() {
        assert_eq!(
            decide_plane(facts(false, true, None)),
            NodeDataPlane::Tunnel
        );
    }

    #[test]
    fn online_without_any_endpoint_is_unavailable() {
        assert_eq!(
            decide_plane(facts(true, false, None)),
            NodeDataPlane::Unavailable {
                reason: REASON_TUNNEL_NOT_ESTABLISHED
            }
        );
    }

    #[test]
    fn a_tunnelled_node_gets_a_bridge_relative_target() {
        assert_eq!(
            package_download_target(
                &NodeDataPlane::Tunnel,
                "com.example.bot",
                "gw.lan",
                19876
            ),
            "/api/packages/com.example.bot/download"
        );
    }

    #[test]
    fn a_direct_node_gets_the_absolute_url() {
        assert_eq!(
            package_download_target(
                &NodeDataPlane::Direct {
                    endpoint: "http://10.0.0.2:19900".into()
                },
                "com.example.bot",
                "gw.lan",
                19876
            ),
            "http://gw.lan:19876/api/packages/com.example.bot/download"
        );
    }

    #[test]
    fn the_cli_target_is_always_absolute() {
        assert_eq!(
            direct_package_download_url("com.example.bot", "gw.lan", 19876),
            "http://gw.lan:19876/api/packages/com.example.bot/download"
        );
    }

    #[test]
    fn the_local_node_dials_the_bind_host() {
        assert_eq!(
            dispatch_url_host(Some("n1"), "n1", "127.0.0.1", "gw.lan"),
            "127.0.0.1"
        );
        assert_eq!(
            dispatch_url_host(Some("n1"), "n2", "0.0.0.0", "gw.lan"),
            "gw.lan"
        );
    }
}
