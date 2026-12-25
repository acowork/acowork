//! `acowork-node leave` — decommission the node (ADR-055 §6.13.2).
//!
//! Moved out of the one-shot control-plane assembly unchanged: the
//! operation is node business (validate, decide, persist, publish, roll
//! back), and the temporary MQTT client it uses is middleware, not an
//! adapter. The CLI reaches it through [`crate::service::node_admin`].

use std::sync::Arc;

use rumqttc::AsyncClient;
use tokio::sync::Mutex;

use crate::middleware::common::mqtt_client::NodeMqttClient;
use crate::middleware::domain::node_enrollment::shutdown::{clear_retained, drain_running_agents};
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::identity::NodeIdentity;
use crate::state::NodeState;

/// `acowork-node leave [--force]` — decommission the node
/// (ADR-055 §6.13.2). Gracefully drains local Runtimes (unless
/// `--force`), clears the retained status/info/installed topics
/// (which drops the node from the Gateway's view), and leaves
/// identity.json in place so the node can be re-started later.
pub async fn leave(config: NodeConfig, force: bool) -> Result<(), NodeError> {
    config.ensure_dirs()?;

    let identity = NodeIdentity::load_for(&config.home, &config.identity_key())?.ok_or_else(|| {
        NodeError::Identity("No identity.json — run `acowork-node start` first".to_string())
    })?;
    let node_id = identity.node_id.clone();

    // Drain local Runtimes (unless --force): SIGTERM each running
    // agent and wait for it to exit so the broker sees their LWT.
    if !force {
        drain_running_agents(&config.home).await;
    }

    // Rebuild the install table to enumerate the retained `installed`
    // topics that must be cleared.
    let state = NodeState::new(config.max_agents);
    crate::middleware::domain::package::restore_installed_agents(&state, &config.packages_dir());
    let installed: Vec<_> = state.installed_all();

    let node_id_for_cb = node_id.clone();
    let installed_for_cb = installed.clone();
    let bootstrap = Arc::new(move |client: AsyncClient| {
        let node_id = node_id_for_cb.clone();
        let installed = installed_for_cb.clone();
        tokio::spawn(async move {
            clear_retained(&client, &node_id, &installed).await;
        });
    });

    let client = NodeMqttClient::connect(
        &config.gateway_host,
        config.gateway_mqtt_port,
        &node_id,
        // ADR-055 Phase 5a: present the long-lived node token so
        // leave works against an auth-enabled broker.
        Arc::new(Mutex::new(identity.node_token.clone())),
        // One-shot leave does not announce NodeReady.
        None,
        bootstrap,
        None,
    )
    .await?;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    // Disconnect gracefully. The node session installs a retained LastWill
    // ("offline"); letting the socket die without a DISCONNECT makes the
    // broker publish that will, which re-creates the status topic this
    // operation just deleted — the node would stay registered, merely
    // offline, instead of disappearing (ADR-055 §6.13.2: "drop the node
    // from the Gateway's view"). Found by the end-to-end leave test.
    {
        // Clone out of the guard before awaiting: `disconnect` is a request
        // on rumqttc's bounded channel, and holding the shared handle across
        // it would block the poll task that drains that channel.
        let inner = client.shared_handle().lock().await.clone();
        if let Err(e) = inner.disconnect().await {
            tracing::warn!(error = %e, "leave: graceful disconnect failed");
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    drop(client);

    tracing::info!(node_id = %node_id, "Node left (retained cleared)");
    Ok(())
}
