use acowork_core::mqtt_proto::{NodeEnsureAgents, NodeStart, NodeStop};

use super::process_manager;
use crate::model::error::NodeError;

use acowork_core::mqtt_proto::NodeEvent;

use super::reply::Reply;
use crate::model::config::NodeConfig;
use crate::state::SharedNodeState;

pub(super) async fn start(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodeStart,
    node_token: Option<&str>,
) -> NodeEvent {
    let mgr = process_manager(state, config, &reply.node_id, node_token).await;
    // Reply vocabulary (ADR-055 §6.2 idempotency discipline). A
    // start is idempotent, so the three "somebody already has
    // this instance" answers are NOT errors — but they must stay
    // distinguishable, otherwise a caller counting "started"
    // reports work it never did (that lie hid the 2026-12-02
    // duplicate-Runtime storm).
    match mgr
        .start_agent(&cmd.instance_id, &cmd.agent_id, state, cmd.dev_mode, true)
        .await
    {
        Ok(generation) => {
            state.read().await.save_snapshot(&config.home);
            reply.msg(
                "started",
                format!("started '{}' (generation {generation})", cmd.instance_id),
            )
        }
        Err(NodeError::AgentAlreadyRunning(id)) => {
            // A committed, running unit — the intent is satisfied.
            reply.msg("already_running", format!("'{id}' already running"))
        }
        Err(NodeError::AgentStartInFlight(id)) => {
            // Another start owns this instance right now. Not an
            // error for the caller: it is coming up, and spawning
            // a second process would break the instance identity.
            reply.msg("in_flight", format!("'{id}' is already starting"))
        }
        Err(e) => reply.msg(
            "error",
            format!("start '{}' failed: {}", cmd.instance_id, e),
        ),
    }
}

pub(super) async fn stop(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodeStop,
    node_token: Option<&str>,
) -> NodeEvent {
    let mgr = process_manager(state, config, &reply.node_id, node_token).await;
    match mgr
        .stop_agent(&cmd.instance_id, &cmd.agent_id, state)
        .await
    {
        Ok(()) => {
            state.read().await.save_snapshot(&config.home);
            reply.msg("stopped", format!("stopped '{}'", cmd.instance_id))
        }
        Err(NodeError::AgentNotRunning(id)) => {
            // A stop is idempotent, but say which case it was.
            reply.msg("already_stopped", format!("'{id}' already stopped"))
        }
        Err(NodeError::AgentStopInFlight(id)) => {
            reply.msg("in_flight", format!("'{id}' is already stopping"))
        }
        Err(e) => reply.msg(
            "error",
            format!("stop '{}' failed: {}", cmd.instance_id, e),
        ),
    }
}

pub(super) async fn ensure_agents(
    reply: &Reply,
    state: &SharedNodeState,
    config: &NodeConfig,
    cmd: &NodeEnsureAgents,
    node_token: Option<&str>,
) -> NodeEvent {
// ADR-055 §6.20: declarative bring-up. The Gateway sends the SET
// of instances whose preference is "start with the node" and this
// handler applies it against the node's own unit table — the only
// view that is authoritative. Level-triggered, so a replayed or
// repeated command (retained topic replay, presence heartbeat,
// Gateway retry) is a no-op instead of a second spawn.
//
// Deliberately additive: an instance missing from the set is left
// alone. The set is "ensure these are up", not "make exactly these
// the running set", so a user-started bot or a System Agent that
// no auto-start preference covers is never stopped by a pass.
    let mgr = process_manager(state, config, &reply.node_id, node_token).await;

    let mut started = 0usize;
    let mut already_running = 0usize;
    let mut failed: Vec<serde_json::Value> = Vec::new();
    for instance_id in &cmd.instance_ids {
        // Cheap pre-check against the authoritative table; the
        // real gate is the single-flight start below, so a
        // racing per-instance `start` still cannot double-spawn.
        if state.read().await.is_running(instance_id) {
            already_running += 1;
            continue;
        }
        let agent_id = match state
            .read()
            .await
            .installed_agents
            .get(instance_id)
            .map(|info| info.agent_id.clone())
        {
            Some(agent_id) => agent_id,
            None => {
                failed.push(serde_json::json!({
                    "instance_id": instance_id,
                    "error": "not installed on this node",
                }));
                continue;
            }
        };
        match mgr
            .start_agent(instance_id, &agent_id, state, cmd.dev_mode, true)
            .await
        {
            Ok(_generation) => started += 1,
            Err(NodeError::AgentAlreadyRunning(_))
            | Err(NodeError::AgentStartInFlight(_)) => already_running += 1,
            Err(e) => failed.push(serde_json::json!({
                "instance_id": instance_id,
                "error": e.to_string(),
            })),
        }
    }
    if started > 0 {
        state.read().await.save_snapshot(&config.home);
    }
    tracing::info!(
        requested = cmd.instance_ids.len(),
        started,
        already_running,
        failed = failed.len(),
        "ensure_agents applied against the node unit table"
    );
    let result = serde_json::json!({
        "started": started,
        "already_running": already_running,
        "failed": failed,
    })
    .to_string();
    reply.json(
        if failed.is_empty() { "ok" } else { "partial" },
        format!(
            "ensure_agents: {started} started, {already_running} already running, {} failed",
            failed.len()
        ),
        result,
    )
}
