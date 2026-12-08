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

pub mod daemon;
pub mod plane;
pub mod enroll;
pub mod oneshot;
pub mod shutdown;
pub mod watchdog;





use crate::model::config::NodeConfig;
use crate::model::identity::NodeIdentity;
use crate::state::SharedNodeState;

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




impl NodeControlPlane {
}

