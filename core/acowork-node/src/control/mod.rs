//! MQTT node control plane (ADR-055 §6.2).
//!
//! Topic family (see `acowork_core::node` for the builders):
//!
//! ```text
//! acowork/nodes/{id}/status                          plain "online"/"offline"
//!                                                    Retained + LWT (QoS 1)
//! acowork/nodes/{id}/info                            NodeInfo envelope Retained
//! acowork/nodes/{id}/events                          node-level NodeEvent
//! acowork/nodes/{id}/control/{cmd}                   node-level commands (ping)
//! acowork/nodes/{id}/agents/{aid}/control/{cmd}      agent lifecycle commands
//! acowork/nodes/{id}/agents/{aid}/events             per-agent NodeEvent
//! ```
//!
//! Ownership model (ADR-033 §5): the Gateway OWNS and publishes
//! commands; the Node OWNS and publishes execution results. Every
//! command carries a `request_id` echoed in the reply; QoS 1
//! duplicates are filtered by [`crate::middleware::common::request_dedup::RequestDedup`].

pub mod commands;
pub mod daemon;
pub mod plane;
pub mod enroll;
pub mod incoming;
pub mod oneshot;
pub mod presence;
pub mod shutdown;
pub mod watchdog;
pub mod install_exec;





use crate::config::NodeConfig;
use crate::identity::NodeIdentity;
use crate::state::{NodeState, SharedNodeState};

use crate::middleware::common::mqtt_client::NodeMqttClient;

/// How often the daemon re-publishes the retained `info` heartbeat
/// (§6.15 — keeps `agent_count` / liveness fresh and lets the
/// Gateway detect "online but stuck" via timestamp).
pub(super) const INFO_HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// ADR-113 follow-up: how often the node re-asserts the two retained
/// protocol-state signals `status=online` and `NodeReady`.
///
/// These are STATE, not one-shot events. Historically the ConnAck handler
/// published them exactly once (retained) and the 60 s heartbeat only
/// re-published `NodeInfo`. On a cold start the Gateway's SUBSCRIBE can
/// still be in flight when the node's first PUBLISH lands; if that
/// retained snapshot is missed, no later message ever repairs it — the
/// node process is running and healthy but is invisible in `GET /api/nodes`
/// and has `control_ready: false` forever. Only a *second* node process
/// (or a node reconnect) re-ran ConnAck and accidentally healed it.
///
/// Re-asserting periodically makes convergence depend on neither the
/// launcher nor the start order: any Gateway that subscribes at any time
/// sees the true topology within one interval. Both re-asserts are
/// idempotent downstream — `NodeRegistry::update_status_from_mqtt` only
/// stamps `online_since` on a false→true edge, and
/// `SubsystemReadinessRegistry::transition` is a no-op when already Ready,
/// so this does not bump the bootstrap snapshot version.
pub(super) const PRESENCE_REASSERT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// First re-assert lands quickly, so a cold start does not have to wait a
/// full interval before the node becomes an installable target.
pub(super) const PRESENCE_FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// The node control plane daemon.
pub struct NodeControlPlane {
    config: NodeConfig,
    identity: NodeIdentity,
    state: SharedNodeState,
    client: NodeMqttClient,
    /// ADR-130: the same table the HTTP routes use, so shutdown can end every
    /// live PTY before the process exits.
    shell: crate::shell::SharedShellRegistry,
}

pub use crate::model::node_info::build_node_info;

/// §6.3.3 self-healing: compute and store the node's *current* public
/// host. With `advertise_host_auto` the LAN IP is re-detected on every
/// (re)connect and every heartbeat (a cheap interface enumeration), so
/// a laptop that switches Wi-Fi hotspots converges on the new address
/// within one heartbeat — no node restart, no Runtime restart. Detection
/// failure falls back to the configured `advertise_host` (127.0.0.1),
/// which keeps the control plane loopback-functional. With a fixed
/// `advertise_host` (remote deployments) the configured value is used
/// verbatim and this is a pure no-op.
pub(super) fn refresh_live_advertise_host<S: std::ops::Deref<Target = NodeState>>(
    state: S,
    config: &NodeConfig,
) -> String {
    let host = if config.advertise_host_auto {
        acowork_core::addr::detect_non_loopback_ipv4()
            .filter(|h| h != "127.0.0.1")
            .unwrap_or_else(|| config.advertise_host.clone())
    } else {
        config.advertise_host.clone()
    };
    let host = if host.is_empty() {
        config.advertise_host.clone()
    } else {
        host
    };
    *state
        .live_advertise_host
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = host.clone();
    host
}


impl NodeControlPlane {
}

/// Process-wide event dispatcher — facade over
/// [`crate::middleware::common::mqtt_dispatcher`] (S2).
///
/// The publish seam itself is reusable middleware; only the LSP-relay
/// state publish stays here, because it delegates to the sidecar module.
pub(crate) mod dispatcher {
    pub use crate::middleware::common::mqtt_dispatcher::{
        clear_installed_info, clear_lsps_state, install, publish, publish_installed_info,
    };

    /// Publish the retained node-local LSP relay state (ADR-055 §6.7):
    /// the per-node `lsps` envelope + sidecar status topic. Delegates
    /// to [`crate::sidecar::publish_lsps_state`] with the process-wide
    /// shared handle (used by the sidecar supervisor's transitions).
    pub async fn publish_lsps_state(
        node_id: String,
        advertise_host: String,
        port: u16,
        ready: bool,
    ) -> Result<(), crate::error::NodeError> {
        let Some(shared) = crate::middleware::common::mqtt_dispatcher::shared_client() else {
            tracing::warn!("Node event dispatcher not installed — dropping lsps publish");
            return Ok(());
        };
        let client = shared.lock().await.clone();
        crate::sidecar::publish_lsps_state(&client, &node_id, &advertise_host, port, ready).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_config, test_state};

    #[tokio::test]
    async fn live_host_fixed_config_is_verbatim() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "10.0.0.5".to_string(),
            advertise_host_auto: false,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        assert_eq!(host, "10.0.0.5");
        // The live slot mirrors the configured host.
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            "10.0.0.5"
        );
    }

    #[tokio::test]
    async fn live_host_auto_is_consistent_and_nonempty() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "127.0.0.1".to_string(),
            advertise_host_auto: true,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        // Either a real LAN IP was detected, or detection failed and we
        // fell back to the placeholder — but never empty, and the shared
        // slot always matches what the caller uses for NodeInfo.
        assert!(!host.is_empty());
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            host
        );
    }

}

