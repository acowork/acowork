//! Running-agent reconciliation against the broker view.

use crate::mqtt::agent_registry::SharedAgentRegistry;
use crate::startup::state::SharedState;

/// How often the reconcile loop re-aligns `running_agents` to the
/// authoritative `agent_registry` view. Cheap (a couple of `HashMap`
/// walks) so a 5-second cadence is fine. The loop's first tick fires
/// immediately (retained online snapshots from Runtimes may already
/// be sitting in `agent_registry`); afterwards it is a pure
/// interval — Gateway (re)connects converge through the dispatch
/// event path (the broker replays retained statuses) with this loop
/// as the backstop.
pub const RECONCILE_INTERVAL_SECS: u64 = 5;

/// Age beyond which a `running_agents` entry with no broker `online`
/// backing is treated as stale and dropped. Entries younger than
/// this are considered in-flight: the start path installs the entry
/// as soon as the node acknowledges, but the Runtime still needs
/// time to boot, connect and publish its retained `online` (cold
/// boot after an OS wake can exceed one tick). Dropping such an
/// entry would silently undo a start that is still progressing.
pub const RECONCILE_STALE_GRACE_SECS: u64 = 2 * RECONCILE_INTERVAL_SECS;

/// Re-install (or keep) a `running_agents` entry on an online status
/// transition. Symmetric counterpart of the `offline` branch in the
/// status dispatch path.
///
/// **Why this exists**: the original code only removed the
/// `running_agents` entry on `status=offline`. After an OS sleep/wake
/// the broker fires LWT `offline` (which correctly removes the entry),
/// then 100-300 ms later the Runtime reconnects and publishes
/// `online` — but no path re-installed the entry, so the Gateway's
/// view of "running" diverged from the broker's view of "online". The
/// Desktop showed `休眠`, POST `/start` short-circuited via the
/// ADR-055 idempotent fast-path (because `is_online` is true), and
/// the user could not recover.
///
/// Idempotent: preserves the existing entry's `lifecycle`, `dev_mode`,
/// `debug_state` and `started_at` fields if the entry already
/// exists. The status dispatch handler refines `lifecycle` separately,
/// so this helper only needs to install the bare-minimum liveness shape.
///
/// Auto-sleep was removed in Sept 2026 — this helper now only handles
/// the online transition; `sleeping` no longer exists as a state.
pub(super) async fn track_running_agent_for_status(state: &SharedState, agent_id: &str) {
    let mut gw = state.write().await;
    if gw.running_agents.contains_key(agent_id) {
        // Already tracked — keep the existing rich fields (ready,
        // dev_mode, debug_state, started_at) and just return. Liveness
        // is read from the AgentRegistry (MQTT), never re-derived here.
        tracing::debug!(
            agent_id,
            "running_agents: entry already tracked; keeping rich fields"
        );
        return;
    }
    // The status topic (`acowork/agents/{id}/status`) carries no node
    // identity, so the install record is the only place to learn which
    // node hosts this Runtime. ADR-075 D6: only a MISSING record falls
    // back to the `"local"` bookkeeping anchor — hardcoding it here
    // mis-attributed remote-node Runtimes whenever the Gateway had to
    // re-install the entry (restart / post-wake), which the Desktop's
    // per-node grouping then surfaced as a bogus `local` node.
    let (workspace, resolved_agent_id, node_id) = match gw.installed(agent_id) {
        Some(i) => (
            std::path::PathBuf::from(&i.install_path)
                .join("workspace")
                .to_string_lossy()
                .to_string(),
            i.agent_id.clone(),
            i.node_id.clone(),
        ),
        None => (
            String::new(),
            agent_id.to_string(),
            acowork_core::node::LOCAL_NODE_ID.to_string(),
        ),
    };
    gw.add_running(crate::startup::state::RunningAgentInfo {
        instance_id: agent_id.to_string(),
        agent_id: resolved_agent_id,
        // Node-hosted Runtimes are tracked with `pid = 0`; liveness
        // is guaranteed by the MQTT broker's LWT registry, not by a
        // local process probe.
        pid: 0,
        started_at: chrono::Utc::now(),
        workspace,
        // Hosting node from the install record, `"local"` only when the
        // record is missing (ADR-075 D6).
        node_id,
        // ADR-085: the lifecycle starts at OFFLINE and is upgraded by
        // the status envelope's `state` field the moment the next
        // (retained) publish lands — Desktop capability gates read the
        // state directly, no separate ready signal exists anymore.
        lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::Offline,
        lifecycle_detail: String::new(),
        // Status is online-class; the Runtime's session has been resumed.
        // dev_mode / debug_state default to off until refined by the
        // start path / debug flow.
        dev_mode: false,
        debug_state: crate::startup::state::DebugState::Disabled,
        debug_port: None,
        workspace_config_json: None,
        current_embed_dim: None,
        migration: None,
    });
    tracing::info!(
        agent_id,
        "Auto-tracked node-hosted Runtime from status=online (pid=0, post-wake recovery)"
    );
}

/// Best-effort full reconciliation pass.
///
/// Walks every installed agent, asks the AgentRegistry for the
/// authoritative online/offline state, and re-aligns `running_agents`
/// to match. Designed as the final safety net for the post-wake
/// recovery flow:
///
/// 1. The Gateway MQTT client subscribes to `acowork/agents/+/status`.
///    On every (re)connect the broker replays retained messages.
/// 2. If the Gateway itself (or the broker) restarted while a Runtime
///    was alive, the retained `online` snapshot re-installs the entry
///    here in addition to the live event-driven path.
/// 3. The `reconcile_loop` task in `gateway/mod.rs` calls this every
///    `RECONCILE_INTERVAL` (its first tick fires immediately after
///    the loop starts), so any divergence between `running_agents`
///    (process view) and `agent_registry` (broker view) self-heals
///    without user intervention. A Gateway (re)connect converges
///    through the dispatch event path first — the broker replays
///    retained statuses — with this loop as the interval backstop.
///
/// **Not a substitute** for the dispatch event handlers — those are
/// the low-latency path. This is the consistency / idempotency
/// backstop that catches everything the event path missed (e.g. a
/// crash between the LWT `offline` and the live `online` re-publish).
pub async fn reconcile_running_agents(state: &SharedState, agent_registry: &SharedAgentRegistry) {
    let reg = agent_registry.read().await;
    let online_set: std::collections::HashSet<String> = reg
        .snapshot()
        .into_iter()
        .filter(|(_, s)| s.online)
        .map(|(id, _)| id)
        .collect();
    drop(reg);

    let mut gw = state.write().await;
    // Install missing entries for every agent the broker reports as online.
    let installed_ids: Vec<String> = gw.installed_agents.keys().cloned().collect();
    for agent_id in &installed_ids {
        if online_set.contains(agent_id) && !gw.running_agents.contains_key(agent_id) {
            let workspace = gw
                .installed(agent_id)
                .map(|i| {
                    std::path::PathBuf::from(&i.install_path)
                        .join("workspace")
                        .to_string_lossy()
                        .to_string()
                })
                .unwrap_or_default();
            let resolved_agent_id = gw
                .installed(agent_id)
                .map(|i| i.agent_id.clone())
                .unwrap_or_else(|| agent_id.clone());
            gw.add_running(crate::startup::state::RunningAgentInfo {
                instance_id: agent_id.clone(),
                agent_id: resolved_agent_id,
                pid: 0,
                started_at: chrono::Utc::now(),
                workspace,
                // ADR-075 D6: fallback anchor for the local node.
                node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::Offline,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::startup::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            });
            tracing::info!(
                agent_id = %agent_id,
                "reconcile_running_agents: installed missing entry from broker online view"
            );
        }
    }
    // Drop stale entries that the broker no longer reports as online.
    //
    // Grace window: an entry younger than RECONCILE_STALE_GRACE_SECS
    // is treated as in-flight — a just-acknowledged start whose
    // Runtime has not published its retained `online` yet (cold boot
    // after an OS wake can take longer than one tick). Dropping it
    // would silently undo the start and flick the UI back to
    // "stopped"; the next tick can drop it once it truly ages out.
    let stale: Vec<String> = gw
        .running_agents
        .iter()
        .filter(|(id, info)| {
            if online_set.contains(id.as_str()) {
                return false;
            }
            let age = chrono::Utc::now().signed_duration_since(info.started_at);
            age.num_seconds() >= RECONCILE_STALE_GRACE_SECS as i64
        })
        .map(|(id, _)| id.clone())
        .collect();
    for agent_id in stale {
        gw.remove_running(&agent_id);
        tracing::info!(
            agent_id = %agent_id,
            grace_secs = RECONCILE_STALE_GRACE_SECS,
            "reconcile_running_agents: dropped stale entry not present in broker online view"
        );
    }
}

/// Periodic reconcile loop (background task). Spawned by
/// `Gateway::run` after the MQTT client connects.
///
/// Cadence: [`RECONCILE_INTERVAL_SECS`] (5 s by default). Each tick
/// re-aligns `running_agents` with the authoritative
/// `agent_registry` view. This is the consistency backstop for the
/// dispatch event handlers: if a transition is missed (broker
/// retained replay ordering, race between LWT `offline` and live
/// `online`, etc.) the next tick self-heals without user
/// intervention.
///
/// The helper body is a couple of `HashMap` walks and `GatewayState`
/// helper calls — no I/O, no allocation in the hot path. We don't
/// wrap it in a `catch_unwind`: a panic here means the gateway is
/// in an undefined state and the right thing to do is let the
/// task die and let the supervisor (or operator) restart the
/// process. Tokio logs a loud warning on task death, which is the
/// right observability surface.
pub async fn run_reconcile_loop(state: SharedState, agent_registry: SharedAgentRegistry) {
    let interval = std::time::Duration::from_secs(RECONCILE_INTERVAL_SECS);
    let mut ticker = tokio::time::interval(interval);
    // First tick fires immediately (the Gateway just started —
    // any retained online snapshots from Runtimes that connected
    // before the Gateway did are now sitting in `agent_registry`).
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tracing::info!(
        interval_secs = RECONCILE_INTERVAL_SECS,
        "reconcile_loop: first tick (immediate)"
    );
    loop {
        ticker.tick().await;
        reconcile_running_agents(&state, &agent_registry).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::state::GatewayState;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    /// Test-only instance identities (ADR-073: must be UUIDv4).
    const INSTANCE_ARCHITECT: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
    const INSTANCE_STALE: &str = "8c9d0e1f-2a3b-4c4c-8d5d-be6f7a8b9c0d";
    const INSTANCE_BOOTING: &str = "9d0e1f2a-3b4c-4d5d-8e6e-cf7a8b9c0d1e";

    fn test_state() -> SharedState {
        Arc::new(RwLock::new(GatewayState::new(
            "/tmp/acowork-dispatch-test-vault",
        )))
    }
    fn installed_agent_info(node_id: &str) -> crate::startup::state::AgentInfo {
        crate::startup::state::AgentInfo {
            instance_id: INSTANCE_ARCHITECT.to_string(),
            agent_id: "com.acowork.architect".to_string(),
            version: "1.0.0".to_string(),
            name: "Architect".to_string(),
            install_path: "/tmp/pkg/architect".to_string(),
            manifest: acowork_core::AgentManifest {
                config: Default::default(),
                labels: Vec::new(),
                mcp_servers: Vec::new(),
                agent_id: "com.acowork.architect".to_string(),
                version: "1.0.0".to_string(),
                name: "Architect".to_string(),
                role: None,
                avatar: None,
                builtin_avatar: None,
                description: "test".to_string(),
                author: "test".to_string(),
                runtime_version: "0.1.0".to_string(),
                permissions: vec![],
                triggers: vec![],
                llm: Default::default(),
                memory: Default::default(),
                identity_deps: vec![],
                tools: vec![],
                capabilities: Default::default(),
                resources: Default::default(),
                sandbox: Default::default(),
                dev: false,
                skills: Default::default(),
                subagents: Default::default(),
            },
            node_id: node_id.to_string(),
        }
    }
    #[tokio::test]
    async fn track_running_agent_for_status_installs_entry_on_online() {
        let state = test_state();
        // Seed an installed agent (the helper derives the workspace
        // path from `installed_agents[agent_id].install_path`).
        {
            let mut gw = state.write().await;
            gw.installed_agents.insert(
                INSTANCE_ARCHITECT.to_string(),
                crate::startup::state::AgentInfo {
                    instance_id: INSTANCE_ARCHITECT.to_string(),
                    agent_id: "com.acowork.architect".to_string(),
                    version: "1.0.0".to_string(),
                    name: "Architect".to_string(),
                    install_path: "/tmp/pkg/architect".to_string(),
                    manifest: acowork_core::AgentManifest {
                        config: Default::default(),
                        labels: Vec::new(),
                        mcp_servers: Vec::new(),
                        agent_id: "com.acowork.architect".to_string(),
                        version: "1.0.0".to_string(),
                        name: "Architect".to_string(),
                        role: None,
                        avatar: None,
                        builtin_avatar: None,
                        description: "test".to_string(),
                        author: "test".to_string(),
                        runtime_version: "0.1.0".to_string(),
                        permissions: vec![],
                        triggers: vec![],
                        llm: Default::default(),
                        memory: Default::default(),
                        identity_deps: vec![],
                        tools: vec![],
                        capabilities: Default::default(),
                        resources: Default::default(),
                        sandbox: Default::default(),
                        dev: false,
                        skills: Default::default(),
                        subagents: Default::default(),
                    },
                    node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                },
            );
        }

        // No entry pre-condition.
        assert!(
            !state.read().await.is_running(INSTANCE_ARCHITECT),
            "preflight: entry must NOT exist before the status transition"
        );

        // Dispatch the online-class status.
        track_running_agent_for_status(&state, INSTANCE_ARCHITECT).await;

        // Post-condition: entry installed, pid=0 (node-hosted).
        let entry = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .cloned()
            .expect("entry must be installed after status=online");
        assert_eq!(entry.pid, 0, "node-hosted Runtime is tracked with pid=0");
    }
    #[tokio::test]
    async fn track_running_agent_for_status_takes_node_id_from_install_record() {
        const REMOTE: &str = "9f1c4e2a-1111-4bbb-8ccc-0123456789ab";
        const UNKNOWN: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

        let state = test_state();
        {
            let mut gw = state.write().await;
            gw.installed_agents
                .insert(INSTANCE_ARCHITECT.to_string(), installed_agent_info(REMOTE));
        }

        track_running_agent_for_status(&state, INSTANCE_ARCHITECT).await;
        let entry = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .cloned()
            .expect("entry must be installed");
        assert_eq!(
            entry.node_id, REMOTE,
            "node_id must come from the install record, not the `local` anchor"
        );

        // No install record (inventory not aggregated yet) → the
        // documented `local` fallback is the only correct answer.
        track_running_agent_for_status(&state, UNKNOWN).await;
        let entry = state
            .read()
            .await
            .running_agents
            .get(UNKNOWN)
            .cloned()
            .expect("entry must be installed");
        assert_eq!(
            entry.node_id,
            acowork_core::node::LOCAL_NODE_ID,
            "missing record must still fall back to the `local` anchor"
        );
    }
    #[tokio::test]
    async fn track_running_agent_for_status_is_idempotent_on_repeated_online() {
        let state = test_state();
        track_running_agent_for_status(&state, INSTANCE_ARCHITECT).await;
        let started_at_first = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .map(|e| e.started_at)
            .expect("first online installs entry");

        // Sleep so the timestamp would observably change if the helper
        // naively re-inserted the entry.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        track_running_agent_for_status(&state, INSTANCE_ARCHITECT).await;

        let started_at_second = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .map(|e| e.started_at)
            .expect("entry must still exist after repeated online signal");
        assert_eq!(
            started_at_first, started_at_second,
            "repeated online signals must NOT reset started_at"
        );
    }
    #[tokio::test]
    async fn reconcile_running_agents_installs_missing_entry_from_broker_view() {
        let state = test_state();
        // Seed an installed agent.
        {
            let mut gw = state.write().await;
            gw.installed_agents.insert(
                INSTANCE_ARCHITECT.to_string(),
                crate::startup::state::AgentInfo {
                    instance_id: INSTANCE_ARCHITECT.to_string(),
                    agent_id: "com.acowork.architect".to_string(),
                    version: "1.0.0".to_string(),
                    name: "Architect".to_string(),
                    install_path: "/tmp/pkg/architect".to_string(),
                    manifest: acowork_core::AgentManifest {
                        config: Default::default(),
                        labels: Vec::new(),
                        mcp_servers: Vec::new(),
                        agent_id: "com.acowork.architect".to_string(),
                        version: "1.0.0".to_string(),
                        name: "Architect".to_string(),
                        role: None,
                        avatar: None,
                        builtin_avatar: None,
                        description: "test".to_string(),
                        author: "test".to_string(),
                        runtime_version: "0.1.0".to_string(),
                        permissions: vec![],
                        triggers: vec![],
                        llm: Default::default(),
                        memory: Default::default(),
                        identity_deps: vec![],
                        tools: vec![],
                        capabilities: Default::default(),
                        resources: Default::default(),
                        sandbox: Default::default(),
                        dev: false,
                        skills: Default::default(),
                        subagents: Default::default(),
                    },
                    node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                },
            );
        }

        // Simulate: the broker says `online` (e.g. a retained snapshot
        // arrived while the Gateway's event handler was on a backoff),
        // but `running_agents` has no entry — this is the 2026-09-07
        // desync the user observed.
        let reg = crate::mqtt::agent_registry::new_shared_registry();
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::AgentStatus(
                    acowork_core::mqtt_proto::AgentStatus {
                        agent_id: "com.acowork.architect".to_string(),
                        online: true,
                        instance_id: INSTANCE_ARCHITECT.to_string(),
                        node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                        state: 4,
                        detail: String::new(),
                    },
                ),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);
        reg.write().await.update_from_mqtt(
            &format!("acowork/agents/{}/status", INSTANCE_ARCHITECT),
            &payload,
        );
        assert!(
            reg.read().await.is_online(INSTANCE_ARCHITECT),
            "preflight: broker says online"
        );
        assert!(
            !state.read().await.is_running(INSTANCE_ARCHITECT),
            "preflight: gateway says NOT running (DESYNC)"
        );

        reconcile_running_agents(&state, &reg).await;

        let entry = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .cloned()
            .expect("reconcile must install the missing entry from broker online view");
        assert_eq!(entry.pid, 0, "reconciled entry is node-hosted");
    }
    #[tokio::test]
    async fn reconcile_running_agents_drops_stale_entries_no_longer_in_broker_view() {
        let state = test_state();
        // Plant a stale entry: the agent is in `running_agents` but the
        // broker has never seen it (fresh registry), and the entry is
        // OLDER than the reconcile grace window — only then may
        // reconcile drop it.
        {
            let mut gw = state.write().await;
            gw.add_running(crate::startup::state::RunningAgentInfo {
                instance_id: INSTANCE_STALE.to_string(),
                agent_id: "com.acowork.stale".to_string(),
                pid: 0,
                started_at: chrono::Utc::now() - chrono::Duration::seconds(60),
                workspace: String::new(),
                // ADR-075 D6: fallback anchor for the local node.
                node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::startup::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            });
        }
        // Empty broker registry — no agent is reported online.
        let reg = crate::mqtt::agent_registry::new_shared_registry();

        reconcile_running_agents(&state, &reg).await;

        assert!(
            !state.read().await.is_running(INSTANCE_STALE),
            "stale entry must be dropped by reconcile (broker says offline)"
        );
    }
    #[tokio::test]
    async fn reconcile_running_agents_preserves_fresh_in_flight_entries() {
        let state = test_state();
        // Plant a just-installed entry (started_at = now): the broker
        // has no record of this agent yet, but the entry is younger
        // than RECONCILE_STALE_GRACE_SECS.
        {
            let mut gw = state.write().await;
            gw.add_running(crate::startup::state::RunningAgentInfo {
                instance_id: INSTANCE_BOOTING.to_string(),
                agent_id: "com.acowork.booting".to_string(),
                pid: 0,
                started_at: chrono::Utc::now(),
                workspace: String::new(),
                // ADR-075 D6: fallback anchor for the local node.
                node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::Offline,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::startup::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            });
        }
        // Empty broker registry — no agent is reported online yet.
        let reg = crate::mqtt::agent_registry::new_shared_registry();

        reconcile_running_agents(&state, &reg).await;

        assert!(
            state.read().await.is_running(INSTANCE_BOOTING),
            "in-flight entry younger than RECONCILE_STALE_GRACE_SECS must survive reconcile"
        );
    }
    #[tokio::test]
    async fn reconcile_running_agents_preserves_entries_consistent_with_broker_view() {
        let state = test_state();
        let reg = crate::mqtt::agent_registry::new_shared_registry();
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::AgentStatus(
                    acowork_core::mqtt_proto::AgentStatus {
                        agent_id: "com.acowork.architect".to_string(),
                        online: true,
                        instance_id: INSTANCE_ARCHITECT.to_string(),
                        node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                        state: 4,
                        detail: String::new(),
                    },
                ),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);
        reg.write().await.update_from_mqtt(
            &format!("acowork/agents/{}/status", INSTANCE_ARCHITECT),
            &payload,
        );

        track_running_agent_for_status(&state, INSTANCE_ARCHITECT).await;
        let started_at = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .map(|e| e.started_at)
            .expect("preflight: entry exists");

        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        reconcile_running_agents(&state, &reg).await;

        let entry = state
            .read()
            .await
            .running_agents
            .get(INSTANCE_ARCHITECT)
            .cloned()
            .expect("entry must still exist after idempotent reconcile");
        assert_eq!(
            entry.started_at, started_at,
            "consistent entries must NOT be re-installed (started_at preserved)"
        );
    }
}
