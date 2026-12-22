//! Command execution for the node control plane (ADR-055 §6.2).
//!
//! One module per command; `handle` is the UUID gate plus the dispatch.
//! The MQTT edge reaches this through [`crate::service::node_control`].

use acowork_core::mqtt_proto::{node_control_command, NodeControlCommand, NodeEvent};
use acowork_core::AgentInstanceId;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::model::config::NodeConfig;
use advertise::refresh_live_advertise_host;
pub(crate) mod advertise;
mod clone;
mod install;
mod lifecycle;
mod publish;
mod reply;
mod self_update;
mod skills_import;
mod uninstall;
mod upgrade;

use reply::Reply;
use crate::middleware::domain::agent_lifecycle::DaemonAgentLifecycle;
use crate::model::identity::NodeIdentity;
use crate::service::agent_lifecycle::{LaunchContext, RuntimeBridgeEndpoints};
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
        Command::SelfUpdate(_) => return None,
    })
}

/// The launch facts a lifecycle command runs with.
///
/// One construction site, because the facts must agree: the **current**
/// proxy advertise endpoint (§6.3.3 — the machine may have changed
/// networks since boot) and the credential the Runtime authenticates
/// with. `start`, `stop` and the declarative `ensure` all use it, so
/// three copies would be three chances to keep a stale endpoint.
///
/// The service is command-scoped and holds no process map of its own —
/// the state is the unit table's (`model::unit`) — which is why building
/// one per command cannot lose anything, and why cross-command exclusion
/// belongs to the table rather than to a long-lived executor.
async fn launch_context(
    state: &SharedNodeState,
    config: &NodeConfig,
    node_id: &str,
    node_token: Option<&str>,
    runtime_endpoints: &RuntimeBridgeEndpoints,
) -> LaunchContext {
    let live = refresh_live_advertise_host(state, config);
    LaunchContext {
        node_id: node_id.to_string(),
        http_advertise_endpoint: Some(config.proxy_advertise_endpoint_for(&live)),
        node_token: node_token.map(str::to_string),
        runtime_endpoints: runtime_endpoints.clone(),
    }
}

/// Decode an incoming envelope and dispatch a command to its handler.
///
/// Idempotent semantics per ADR-055 §6.2:
/// - `ping` → always succeeds (stateless);
/// - `start`/`stop` → already-running / already-exited return success;
/// - `install`/`uninstall`/`skills_import` → local package operations;
///
/// Direct (non-daemon) entry point with no tunnel overrides; the daemon
/// uses [`handle_command_with_endpoints`].
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn handle_command(
    state: &SharedNodeState,
    config: &NodeConfig,
    command: &NodeControlCommand,
    // ADR-055 Phase 5a: the node's long-lived token, attached to
    // package downloads as `X-ACowork-Node-Token`. `None` when not
    // enrolled yet (downloads then work only against brokers with
    // auth disabled).
    node_token: Option<&str>,
) -> NodeEvent {
    handle_command_with_endpoints(
        state,
        config,
        command,
        node_token,
        &RuntimeBridgeEndpoints::default(),
    )
    .await
}

/// Like [`handle_command`], with the tunnel bridge endpoints the daemon
/// resolved for spawned Runtimes (ADR-134). Kept as a separate entry so
/// the many direct callers (tests, one-shot paths) keep the plain
/// four-argument shape and a direct node launches Runtimes with the same
/// flags as before.
pub(crate) async fn handle_command_with_endpoints(
    state: &SharedNodeState,
    config: &NodeConfig,
    command: &NodeControlCommand,
    // ADR-055 Phase 5a: the node's long-lived token, attached to
    // package downloads as `X-ACowork-Node-Token`. `None` when not
    // enrolled yet (downloads then work only against brokers with
    // auth disabled).
    node_token: Option<&str>,
    runtime_endpoints: &RuntimeBridgeEndpoints,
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
        Some(Command::Start(cmd)) => {
            let service = DaemonAgentLifecycle::new(config.clone(), state.clone());
            let ctx = launch_context(
                state,
                config,
                &reply.node_id,
                node_token,
                runtime_endpoints,
            )
            .await;
            lifecycle::start(&reply, &service, &ctx, cmd).await
        }
        Some(Command::Stop(cmd)) => {
            let service = DaemonAgentLifecycle::new(config.clone(), state.clone());
            let ctx = launch_context(
                state,
                config,
                &reply.node_id,
                node_token,
                runtime_endpoints,
            )
            .await;
            lifecycle::stop(&reply, &service, &ctx, cmd).await
        }
        Some(Command::EnsureAgents(cmd)) => {
            let service = DaemonAgentLifecycle::new(config.clone(), state.clone());
            let ctx = launch_context(
                state,
                config,
                &reply.node_id,
                node_token,
                runtime_endpoints,
            )
            .await;
            lifecycle::ensure_agents(&reply, &service, &ctx, cmd).await
        }
        Some(Command::SelfUpdate(cmd)) => self_update::handle(&reply, cmd).await,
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

/// The daemon's command executor: node configuration plus the shared
/// state handle, one command at a time.
pub struct DaemonNodeControl {
    config: NodeConfig,
    state: SharedNodeState,
    /// ADR-134: live identity shared with the MQTT edge and bootstrap.
    /// Read per command so a command that lands right after
    /// `enroll_result` uses the freshly minted node token instead of a
    /// snapshot taken when the connection was established.
    live_identity: Option<Arc<RwLock<NodeIdentity>>>,
    /// ADR-134: tunnel bridge endpoints injected into launched Runtimes.
    runtime_endpoints: RuntimeBridgeEndpoints,
}

impl DaemonNodeControl {
    pub fn new(config: NodeConfig, state: SharedNodeState) -> Self {
        Self {
            config,
            state,
            live_identity: None,
            runtime_endpoints: RuntimeBridgeEndpoints::default(),
        }
    }

    /// Daemon constructor with the live identity slot and the tunnel
    /// bridge endpoints resolved at startup (ADR-134).
    pub fn with_runtime(
        config: NodeConfig,
        state: SharedNodeState,
        live_identity: Arc<RwLock<NodeIdentity>>,
        runtime_endpoints: RuntimeBridgeEndpoints,
    ) -> Self {
        Self {
            config,
            state,
            live_identity: Some(live_identity),
            runtime_endpoints,
        }
    }
}

#[async_trait::async_trait]
impl crate::service::node_control::NodeControlService for DaemonNodeControl {
    async fn handle(
        &self,
        command: &NodeControlCommand,
        node_token: Option<&str>,
    ) -> NodeEvent {
        // Prefer the live identity's token: the MQTT edge's snapshot can
        // be one enrollment behind on a fresh boot.
        let live_token = match &self.live_identity {
            Some(identity) => identity
                .read()
                .await
                .node_token
                .clone()
                .or_else(|| node_token.map(str::to_string)),
            None => node_token.map(str::to_string),
        };
        handle_command_with_endpoints(
            &self.state,
            &self.config,
            command,
            live_token.as_deref(),
            &self.runtime_endpoints,
        )
        .await
    }
}
