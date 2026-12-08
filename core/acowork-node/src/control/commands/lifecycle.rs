//! Agent lifecycle commands: `start`, `stop`, `ensure_agents`.
//!
//! The adapter side of [`AgentLifecycleService`]: it turns the service's
//! outcome vocabulary into the ADR-055 §6.2 reply vocabulary and nothing
//! else — the single-flight gate, the snapshot and the re-adopt rules
//! live behind the trait.

use acowork_core::mqtt_proto::{NodeEnsureAgents, NodeEvent, NodeStart, NodeStop};

use super::reply::Reply;
use crate::service::agent_lifecycle::{AgentLifecycleService, LaunchContext, StartOutcome, StopOutcome};

pub(super) async fn start(
    reply: &Reply,
    service: &dyn AgentLifecycleService,
    ctx: &LaunchContext,
    cmd: &NodeStart,
) -> NodeEvent {
    // Reply vocabulary (ADR-055 §6.2 idempotency discipline). A start is
    // idempotent, so the "somebody already has this instance" answers are
    // NOT errors — but they must stay distinguishable, otherwise a caller
    // counting "started" reports work it never did (that lie hid the
    // 2026-12-02 duplicate-Runtime storm).
    match service
        .start(ctx, &cmd.instance_id, &cmd.agent_id, cmd.dev_mode)
        .await
    {
        Ok(StartOutcome::Started { generation }) => reply.msg(
            "started",
            format!("started '{}' (generation {generation})", cmd.instance_id),
        ),
        Ok(StartOutcome::AlreadyRunning { instance_id }) => {
            reply.msg("already_running", format!("'{instance_id}' already running"))
        }
        Ok(StartOutcome::StartInFlight { instance_id }) => {
            reply.msg("in_flight", format!("'{instance_id}' is already starting"))
        }
        Err(e) => reply.msg(
            "error",
            format!("start '{}' failed: {}", cmd.instance_id, e),
        ),
    }
}

pub(super) async fn stop(
    reply: &Reply,
    service: &dyn AgentLifecycleService,
    ctx: &LaunchContext,
    cmd: &NodeStop,
) -> NodeEvent {
    match service.stop(ctx, &cmd.instance_id, &cmd.agent_id).await {
        Ok(StopOutcome::Stopped) => reply.msg("stopped", format!("stopped '{}'", cmd.instance_id)),
        Ok(StopOutcome::AlreadyStopped { instance_id }) => {
            // A stop is idempotent, but say which case it was.
            reply.msg("already_stopped", format!("'{instance_id}' already stopped"))
        }
        Ok(StopOutcome::StopInFlight { instance_id }) => {
            reply.msg("in_flight", format!("'{instance_id}' is already stopping"))
        }
        Err(e) => reply.msg("error", format!("stop '{}' failed: {}", cmd.instance_id, e)),
    }
}

/// ADR-055 §6.20: declarative bring-up. The Gateway sends the SET of
/// instances whose preference is "start with the node" and the service
/// applies it against the node's own unit table — the only view that is
/// authoritative. Level-triggered, so a replayed or repeated command is a
/// no-op instead of a second spawn.
pub(super) async fn ensure_agents(
    reply: &Reply,
    service: &dyn AgentLifecycleService,
    ctx: &LaunchContext,
    cmd: &NodeEnsureAgents,
) -> NodeEvent {
    let report = service.ensure(ctx, &cmd.instance_ids, cmd.dev_mode).await;
    let failed: Vec<serde_json::Value> = report
        .failed
        .iter()
        .map(|(instance_id, error)| {
            serde_json::json!({ "instance_id": instance_id, "error": error })
        })
        .collect();
    let result = serde_json::json!({
        "started": report.started,
        "already_running": report.already_running,
        "failed": failed,
    })
    .to_string();
    reply.json(
        if report.failed.is_empty() { "ok" } else { "partial" },
        format!(
            "ensure_agents: {} started, {} already running, {} failed",
            report.started,
            report.already_running,
            report.failed.len()
        ),
        result,
    )
}