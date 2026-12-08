//! `leave` teardown: clear the node's retained MQTT set and drain the
//! running Runtimes before the daemon exits (ADR-055 §6.13.2).
//!
//! S3: moved out of `control/mod.rs` unchanged.

use acowork_core::node::{
    node_agent_installed_topic, node_info_topic, node_lsps_topic, node_sidecar_status_topic,
    node_status_topic,
};
use rumqttc::{AsyncClient, QoS};

use crate::middleware::common::process_ops::kill_agent_process;
use crate::state::NodeState;

/// Clear a node's retained status/info/installed topics with zero-byte
/// publishes (MQTT delete semantics). Used by `leave` (current name).
pub(super) async fn clear_retained(
    client: &AsyncClient,
    node_id: &str,
    installed: &[crate::model::agent::InstalledAgent],
) {
    let _ = client
        .publish(node_status_topic(node_id), QoS::AtLeastOnce, true, Vec::new())
        .await;
    let _ = client
        .publish(node_info_topic(node_id), QoS::AtLeastOnce, true, Vec::new())
        .await;
    for entry in installed {
        let _ = client
            .publish(
                node_agent_installed_topic(node_id, &entry.instance_id),
                QoS::AtLeastOnce,
                true,
                Vec::new(),
            )
            .await;
    }
    // ADR-055 §6.7: also clear the node-local LSP relay retained set.
    let _ = client
        .publish(node_lsps_topic(node_id), QoS::AtLeastOnce, true, Vec::new())
        .await;
    let _ = client
        .publish(
            node_sidecar_status_topic(node_id, "lsp_relay"),
            QoS::AtLeastOnce,
            true,
            Vec::new(),
        )
        .await;
}

/// SIGTERM every running Runtime tracked in the persisted snapshot and
/// wait for each to exit (ADR-055 §6.13.2 `leave` graceful drain).
pub(super) async fn drain_running_agents(home: &std::path::Path) {
    let Some(snapshot) = NodeState::load_snapshot(home) else {
        return;
    };
    for agent in snapshot.agents {
        tracing::info!(agent_id = %agent.agent_id, pid = agent.pid, "Draining Runtime for leave");
        if let Err(e) = kill_agent_process(agent.pid).await {
            tracing::warn!(pid = agent.pid, error = %e, "Failed to terminate Runtime during leave");
            continue;
        }
        // Wait up to ~10s for the process to exit so the broker observes
        // the Runtime LWT before we clear the node retained set.
        for _ in 0..40 {
            if !crate::middleware::common::process_ops::is_process_alive(agent.pid) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
}
