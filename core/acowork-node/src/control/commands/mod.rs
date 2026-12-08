//! Command execution for the node control plane (ADR-055 §6.2).
//!
//! S3 step 1: the dispatcher moved out of `control/mod.rs` unchanged so the
//! daemon loop and the command surface can be reviewed separately. The
//! per-command split (one module per capability) is the next step; this one
//! is pure file surgery.

use acowork_core::mqtt_proto::{node_control_command, NodeControlCommand, NodeEvent};
use acowork_core::AgentInstanceId;

use crate::config::NodeConfig;
use super::refresh_live_advertise_host;
mod clone;
mod install;
mod lifecycle;
mod publish;
mod reply;
mod skills_import;
mod uninstall;
mod upgrade;

use reply::Reply;
use crate::process::ProcessManager;
use crate::state::SharedNodeState;

/// The instance id an agent-scoped command carries (ADR-073), or `None`
/// for the node-scoped commands (`Ping`, `EnsureAgents`).
pub(super) fn agent_lifecycle_instance_id(command: Option<&node_control_command::Command>) -> Option<&str> {
    use node_control_command::Command;
    Some(match command? {
        Command::Start(c) => &c.instance_id,
        Command::Stop(c) => &c.instance_id,
        Command::Install(c) => &c.instance_id,
        Command::Uninstall(c) => &c.instance_id,
        Command::SkillsImport(c) => &c.instance_id,
        Command::Clone(c) => &c.instance_id,
        Command::Upgrade(c) => &c.instance_id,
        Command::PublishPrepare(c) => &c.instance_id,
        Command::PublishBuild(c) => &c.instance_id,
        // Node-scoped: no single instance to scope the UUID gate to. Each
        // entry in the set is validated by the start path itself.
        Command::EnsureAgents(_) => return None,
        Command::Ping(_) => return None,
    })
}

/// The [`ProcessManager`] a lifecycle command runs through.
///
/// One construction site, because its arguments are facts that must agree:
/// the log rotation policy, the broker address the Runtime is told to
/// connect to, and the **current** proxy advertise endpoint (§6.3.3 — the
/// machine may have changed networks since boot). `start`, `stop` and the
/// declarative `ensure` all act through it, so three copies would be three
/// chances for one of them to keep a stale endpoint.
///
/// The manager is a command-scoped executor holding no state of its own —
/// the state is the unit table's (`state::unit`) — which is why
/// constructing one per command cannot lose anything, and why cross-command
/// exclusion belongs to the table rather than to a long-lived manager.
async fn process_manager(
    state: &SharedNodeState,
    config: &NodeConfig,
    node_id: &str,
    node_token: Option<&str>,
) -> ProcessManager {
    let live = refresh_live_advertise_host(state.read().await, config);
    ProcessManager::new(
        config.log_file_size_mb,
        config.log_file_count,
        Some(config.gateway_mqtt_port),
        config.gateway_host.clone(),
        node_id.to_string(),
        Some(config.proxy_advertise_endpoint_for(&live)),
        node_token.map(str::to_string),
    )
}

/// Decode an incoming envelope and dispatch a command to its handler.
///
/// Idempotent semantics per ADR-055 §6.2:
/// - `ping` → always succeeds (stateless);
/// - `start`/`stop` → already-running / already-exited return success;
/// - `install`/`uninstall`/`skills_import` → local package operations;
pub(super) async fn handle_command(
    state: &SharedNodeState,
    config: &NodeConfig,
    command: &NodeControlCommand,
    // ADR-055 Phase 5a: the node's long-lived token, attached to
    // package downloads as `X-ACowork-Node-Token`. `None` when not
    // enrolled yet (downloads then work only against brokers with
    // auth disabled).
    node_token: Option<&str>,
) -> NodeEvent {
    use node_control_command::Command;

    let reply = Reply::new(command);

    // ADR-073 / security: every agent-scoped command must carry a
    // well-formed UUID instance id BEFORE it reaches any filesystem,
    // process, or topic side effect — a spoofed/truncated id would
    // otherwise key install dirs and MQTT topics arbitrarily. `Ping`
    // is node-scoped and has no instance id.
    if let Some(instance_id) = agent_lifecycle_instance_id(command.command.as_ref())
        && AgentInstanceId::from_string(instance_id.to_string()).is_err()
    {
        return reply.msg(
            "error",
            format!(
                "invalid instance_id '{instance_id}' for '{}' (expected a valid UUID, ADR-073)",
                command.request_id
            ),
        );
    }

    match command.command.as_ref() {
        Some(Command::Ping(_)) => reply.msg("ok", "pong".to_string()),
        Some(Command::Start(cmd)) =>
            lifecycle::start(&reply, state, config, cmd, node_token).await,
        Some(Command::Stop(cmd)) =>
            lifecycle::stop(&reply, state, config, cmd, node_token).await,
        Some(Command::EnsureAgents(cmd)) =>
            lifecycle::ensure_agents(&reply, state, config, cmd, node_token).await,
        Some(Command::Uninstall(cmd)) =>
            uninstall::handle(&reply, state, config, cmd).await,
        Some(Command::SkillsImport(cmd)) =>
            skills_import::handle(&reply, state, cmd).await,
        Some(Command::Install(cmd)) =>
            install::handle(&reply, state, cmd).await,
        Some(Command::Clone(cmd)) =>
            clone::handle(&reply, state, config, cmd).await,
        Some(Command::Upgrade(cmd)) =>
            upgrade::handle(&reply, state, config, cmd, node_token).await,
        Some(Command::PublishPrepare(cmd)) =>
            publish::prepare(&reply, state, cmd).await,
        Some(Command::PublishBuild(cmd)) =>
            publish::build(&reply, state, config, cmd).await,
        None => reply.msg("error", "empty command payload".to_string()),
    }
}

#[cfg(test)]
mod tests;
