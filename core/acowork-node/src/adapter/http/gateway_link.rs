//! `PATCH /node/gateway` — re-point the running Node at the same Gateway
//! reached another way (ADR-136).
//!
//! A Gateway reached over the LAN and the same Gateway reached over the relay
//! are one Gateway: one identity bucket, one Node, one set of hosted
//! Runtimes. Only the data path differs, and the Node's path is frozen where
//! it was dialled — so the party that learns the new address (the Desktop,
//! which switched the configuration) hands it to the running Node instead of
//! restarting it. A restart would take every Runtime — and the turn it is in
//! the middle of — down with it.
//!
//! Auth: the shared node-token guard, like every other node-local route.
//! Only loopback callers are useful here, but the token is what decides.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::patch;
use axum::{Json, Router};
use serde::Deserialize;

use crate::adapter::http::state::NodeHttpState;
use crate::adapter::node_tunnel::GatewayUpstream;

/// Body of `PATCH /node/gateway`.
#[derive(Debug, Deserialize)]
pub struct GatewayLinkBody {
    /// The Gateway's broker address as `--gateway` spells it (`HOST:PORT`).
    pub gateway: String,
    /// ADR-134 tunnel URL when the Gateway is reached through the relay;
    /// absent or `null` means the Gateway is directly reachable.
    #[serde(default)]
    pub gateway_tunnel: Option<String>,
    /// Port of the Gateway's HTTP listener on a direct upstream. Absent
    /// falls back to the shipped `mqtt + 1` pairing — the caller (the
    /// Desktop) knows the real one from the address it just reached.
    #[serde(default)]
    pub gateway_http_port: Option<u16>,
}

pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let router = Router::new()
        .route("/node/gateway", patch(set_gateway))
        .with_state(state);
    crate::middleware::common::auth::guard(router, identity)
}

/// Turn a request body into the upstream the link should follow.
///
/// Pure so the validation rules (an unreachable scheme would only make the
/// tunnel loop on `tracing::warn` forever) are testable without a link.
fn parse_upstream(body: &GatewayLinkBody) -> Result<GatewayUpstream, String> {
    match body
        .gateway_tunnel
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        Some(url) => {
            crate::model::config::validate_tunnel_url(url)?;
            Ok(GatewayUpstream::Tunnel {
                url: url.to_string(),
            })
        }
        None => {
            let hp = acowork_core::addr::parse_host_port(
                &body.gateway,
                acowork_core::defaults::GATEWAY_MQTT_PORT,
            )?;
            let http_port = match body.gateway_http_port {
                Some(port) if port != 0 => port,
                Some(_) => return Err("gateway_http_port must be 1-65535".to_string()),
                None => hp.port.saturating_add(1),
            };
            Ok(GatewayUpstream::Direct {
                host: hp.host,
                mqtt_port: hp.port,
                http_port,
            })
        }
    }
}

async fn set_gateway(
    State(state): State<NodeHttpState>,
    Json(body): Json<GatewayLinkBody>,
) -> Response {
    let Some(link) = state.gateway_link.clone() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "this node has no gateway link" })),
        )
            .into_response();
    };
    let upstream = match parse_upstream(&body) {
        Ok(u) => u,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e })),
            )
                .into_response();
        }
    };
    link.link.set_upstream(upstream.clone());
    // The client may be sitting in a backoff loop against the path that just
    // went away; the swap alone would leave it there until the backoff came
    // round. A soft restart redials through the new upstream immediately.
    link.mqtt.force_reconnect();
    let kind = match upstream {
        GatewayUpstream::Direct { .. } => "direct",
        GatewayUpstream::Tunnel { .. } => "tunnel",
    };
    tracing::info!(upstream = kind, gateway = %body.gateway, "gateway link re-pointed");
    Json(serde_json::json!({ "ok": true, "upstream": kind })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_body_parses_to_the_gateway_mqtt_address() {
        let upstream = parse_upstream(&GatewayLinkBody {
            gateway: "192.168.1.20:19875".into(),
            gateway_tunnel: None,
            gateway_http_port: None,
        })
        .unwrap();
        assert_eq!(
            upstream,
            GatewayUpstream::Direct {
                host: "192.168.1.20".into(),
                mqtt_port: 19875,
                // No HTTP port given: the shipped pairing.
                http_port: 19876,
            }
        );
        // A Gateway whose HTTP listener was moved is dialled where it is.
        let moved = parse_upstream(&GatewayLinkBody {
            gateway: "192.168.1.20:19875".into(),
            gateway_tunnel: None,
            gateway_http_port: Some(19999),
        })
        .unwrap();
        assert_eq!(
            moved,
            GatewayUpstream::Direct {
                host: "192.168.1.20".into(),
                mqtt_port: 19875,
                http_port: 19999,
            }
        );
        assert!(
            parse_upstream(&GatewayLinkBody {
                gateway: "192.168.1.20:19875".into(),
                gateway_tunnel: None,
                gateway_http_port: Some(0),
            })
            .is_err()
        );
    }

    #[test]
    fn a_tunnel_body_wins_over_the_gateway_address() {
        let upstream = parse_upstream(&GatewayLinkBody {
            gateway: "relay.example.com:19875".into(),
            gateway_tunnel: Some("wss://relay.example.com/node-tunnel".into()),
            gateway_http_port: None,
        })
        .unwrap();
        assert_eq!(
            upstream,
            GatewayUpstream::Tunnel {
                url: "wss://relay.example.com/node-tunnel".into()
            }
        );
    }

    /// A tunnel URL the WS client cannot dial is refused here, not turned
    /// into an endless reconnect loop inside the link.
    #[test]
    fn a_bad_tunnel_url_is_a_bad_request() {
        let err = parse_upstream(&GatewayLinkBody {
            gateway: "192.168.1.20:19875".into(),
            gateway_tunnel: Some("https://relay.example.com/node-tunnel".into()),
            gateway_http_port: None,
        })
        .unwrap_err();
        assert!(err.contains("ws://"), "unexpected error: {err}");
        // An unparseable `--gateway`-shaped address is refused too.
        assert!(
            parse_upstream(&GatewayLinkBody {
                gateway: String::new(),
                gateway_tunnel: None,
                gateway_http_port: None,
            })
            .is_err()
        );
    }
}
