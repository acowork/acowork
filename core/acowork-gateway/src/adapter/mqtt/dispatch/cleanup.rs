//! Node record cleanup (ADR-055 §6.13.3).

use std::sync::Arc;

use crate::mqtt::agent_registry::SharedAgentRegistry;
use crate::mqtt::client::{GatewayMqttClient, MqttQoS};
use crate::mqtt::node_registry::SharedNodeRegistry;
use crate::service::bootstrap::{SharedSubsystemReadinessRegistry, SubsystemId};
use crate::startup::state::SharedState;

use super::ledger::NodeReplayGuard;

/// The handles node teardown needs — a deliberate subset of
/// [`DispatchContext`] so the HTTP layer can run exactly the same cleanup
/// without owning the whole dispatch context. Keeping it small is what lets
/// `DELETE /api/nodes/{id}` and the MQTT-side cleanup share one
/// implementation instead of two that drift apart.
#[derive(Clone)]
pub struct NodeCleanup {
    pub agent_registry: SharedAgentRegistry,
    pub node_registry: SharedNodeRegistry,
    /// Publishes the retained clears. `None` in tests without a broker.
    pub mqtt_client: Option<Arc<GatewayMqttClient>>,
    pub state: SharedState,
    pub bootstrap_registry: Option<SharedSubsystemReadinessRegistry>,
    pub node_replay_guard: Arc<NodeReplayGuard>,
    pub inventory_trigger: Option<crate::mqtt::InventoryNotifierTrigger>,
}

/// How much of a node's history teardown removes. The two scopes exist
/// because the single behaviour that used to run on the offline grace
/// timer conflated "this node is unreachable right now" with "this device
/// was uninstalled", and wiped persisted per-agent data on a Wi-Fi blip
/// (reverted 2026-11-19, `a158c410`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeRemoval {
    /// Forget the node's PRESENCE: registry record, readiness subsystem,
    /// the derived agent tables, and the retained topics. Gateway-owned
    /// user data — `agent_owners` rows and persisted cron entries —
    /// survives, because a re-enrolled device keeps its `node_id` and must
    /// find those facts still there. Correct scope for an explicit delete.
    Presence,
    /// Also drop the durable per-agent data. Only correct when the device
    /// is known to be gone for good — which nothing can establish
    /// automatically, so no timer may pick this scope.
    Full,
}

/// Full record cleanup for one explicitly removed node
/// (ADR-055 §6.13.3).
///
/// `node_id` is the only scope. Installed and running rows hosted on
/// any other node are left alone, and `agent_owners.json` is not
/// rewritten here — a phone-node removal must not drop PC agents out
/// of the shared ownership file.
///
/// Removes the `node.{id}` readiness subsystem (the orchestrator
/// recomputes the aggregated phase on the deregister broadcast), the
/// NodeRegistry record, every instance trace hosted on the node
/// (install table, running table, agent registry, in-memory cron
/// scheduler, persisted cron store), and clears the node's retained
/// broker topics (status / info / ready / lsps / per-instance
/// installed) so no replay or `nodes discover` scan can resurrect the
/// ghost.
///
/// Convergent: every step first checks for real traces, and when none
/// remain the call is a pure no-op. The retained-clear publications
/// echo back through the dispatcher and re-enter this function; the
/// trace check makes that echo a no-op, so cleanup cannot loop.
pub async fn remove_node_records(ctx: &NodeCleanup, node_id: &str, scope: NodeRemoval) {
    let subsystem = SubsystemId(format!("node.{}", node_id));

    // Gather traces first (one read pass) so the no-op decision and
    // the work list are consistent.
    let (instances, running_instances, had_subsystem) = {
        let gw = ctx.state.read().await;
        let instances: Vec<String> = gw
            .installed_agents
            .values()
            .filter(|i| i.node_id == node_id)
            .map(|i| i.instance_id.clone())
            .collect();
        let running: Vec<String> = gw
            .running_agents
            .values()
            .filter(|r| r.node_id == node_id)
            .map(|r| r.instance_id.clone())
            .collect();
        let had_subsystem = ctx
            .bootstrap_registry
            .as_ref()
            .map(|reg| reg.state(&subsystem).is_some())
            .unwrap_or(false);
        (instances, running, had_subsystem)
    };
    let had_registry_record = ctx.node_registry.read().await.get(node_id).is_some();

    if instances.is_empty()
        && running_instances.is_empty()
        && !had_subsystem
        && !had_registry_record
    {
        tracing::debug!(node_id, "Node cleanup found no traces — no-op");
        return;
    }

    tracing::info!(
        node_id,
        instances = instances.len(),
        running = running_instances.len(),
        had_subsystem,
        had_registry_record,
        "Removing node records (ADR-055 §6.13.3)"
    );

    // 1) Readiness subsystem. `deregister` broadcasts a Deregistered
    //    update, so the orchestrator recomputes the phase immediately
    //    without the dead `node.{id}` required subsystem.
    if let Some(registry) = ctx.bootstrap_registry.as_ref() {
        registry.deregister(&subsystem);
    }

    // 2) NodeRegistry record + replay-guard bookkeeping.
    ctx.node_registry.write().await.remove(node_id);
    ctx.node_replay_guard.forget(node_id);

    // 3) Per-instance tables (ADR-073 instance keys). Union install +
    //    running so an entry surviving its install record is covered.
    let mut all_instances = instances.clone();
    for id in &running_instances {
        if !all_instances.contains(id) {
            all_instances.push(id.clone());
        }
    }
    {
        let mut gw = ctx.state.write().await;
        for id in &all_instances {
            gw.remove_installed(id);
            gw.remove_running(id);
            gw.cron_scheduler.unregister_agent(id);
        }
    }
    // Do NOT prune `agent_owners` here. Offline cleanup is about live
    // inventory / running tables; ownership is an audit + ACL fact that
    // must survive Gateway restart and node flaps. Pruning on offline
    // emptied `agent_owners.json` whenever a node missed the reconnect
    // grace window (Desktop then hid every agent under ADR-087
    // fail-closed). Ownership rows are removed only by the explicit
    // uninstall handler. Clearing retained `…/installed` topics must
    // not delete them — that echo is how a grace-window miss wipes
    // the whole table.
    // Bulk inventory clears from a permanently-offline node also need
    // to wake the inventory notifier (Desktop subscribes to one signal
    // per change; coalescing handles the burst on the publish side).
    if let Some(t) = ctx.inventory_trigger.as_ref() {
        t.notify();
    }
    {
        let mut agents = ctx.agent_registry.write().await;
        for id in &all_instances {
            agents.remove(id);
        }
    }
    // Persisted cron entries (blocking file I/O off the async runtime,
    // same pattern as the HTTP uninstall path). Gated by `scope`: cron
    // rows are durable user data, and a node that re-enrolls under the
    // same id would otherwise come back to an emptied schedule.
    let cron_store = match scope {
        NodeRemoval::Full => ctx.state.read().await.cron_store.clone(),
        NodeRemoval::Presence => None,
    };
    if let Some(store) = cron_store {
        for id in &all_instances {
            let store = store.clone();
            let instance_id = id.clone();
            match tokio::task::spawn_blocking(move || store.delete_by_agent(&instance_id)).await {
                Ok(Ok(removed)) => {
                    if removed > 0 {
                        tracing::info!(
                            node_id,
                            instance_id = %id,
                            removed,
                            "Removed persisted cron entries for removed node"
                        );
                    }
                }
                Ok(Err(e)) => tracing::warn!(
                    node_id,
                    instance_id = %id,
                    error = %e,
                    "Failed to remove persisted cron entries"
                ),
                Err(e) => tracing::warn!(
                    node_id,
                    instance_id = %id,
                    error = %e,
                    "Cron store cleanup task failed"
                ),
            }
        }
    }

    // 4) Clear the retained node topics. The empty payloads echo back
    //    into the dispatcher and re-enter this function; the trace
    //    check above turns that echo into a no-op.
    if let Some(client) = ctx.mqtt_client.as_ref() {
        let node_topics = [
            acowork_core::node::node_status_topic(node_id),
            acowork_core::node::node_info_topic(node_id),
            acowork_core::node::node_ready_topic(node_id),
            acowork_core::node::node_lsps_topic(node_id),
        ];
        for topic in node_topics {
            if let Err(e) = client
                .publish_raw(&topic, Vec::new(), MqttQoS::AtLeastOnce, true)
                .await
            {
                tracing::warn!(node_id, topic, error = %e, "Failed to clear retained node topic");
            }
        }
        for id in &all_instances {
            let topic = acowork_core::node::node_agent_installed_topic(node_id, id);
            if let Err(e) = client
                .publish_raw(&topic, Vec::new(), MqttQoS::AtLeastOnce, true)
                .await
            {
                tracing::warn!(
                    node_id,
                    topic,
                    error = %e,
                    "Failed to clear retained installed topic"
                );
            }
        }
    }

    tracing::info!(node_id, "Node records removed");
}
