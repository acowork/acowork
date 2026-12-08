//! Command execution for the node control plane (ADR-055 §6.2).
//!
//! S3 step 1: the dispatcher moved out of `control/mod.rs` unchanged so the
//! daemon loop and the command surface can be reviewed separately. The
//! per-command split (one module per capability) is the next step; this one
//! is pure file surgery.

use acowork_core::mqtt_proto::{node_control_command, NodeControlCommand, NodeEvent};
use acowork_core::node::node_agent_installed_topic;
use acowork_core::AgentInstanceId;

use crate::config::NodeConfig;
use crate::error::NodeError;
use super::{dispatcher, install_exec, refresh_live_advertise_host};
use crate::process::ProcessManager;
use crate::state::SharedNodeState;

/// `EnsureAgents`).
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
    command: &NodeControlCommand,
    node_token: Option<&str>,
) -> ProcessManager {
    let live = refresh_live_advertise_host(state.read().await, config);
    ProcessManager::new(
        config.log_file_size_mb,
        config.log_file_count,
        Some(config.gateway_mqtt_port),
        config.gateway_host.clone(),
        command.node_id.clone(),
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

    let reply = |status: &str, message: String| NodeEvent {
        node_id: command.node_id.clone(),
        request_id: command.request_id.clone(),
        status: status.to_string(),
        message,
        result_json: None,
    };
    // Structured-result reply (publish prepare/build carry a JSON
    // payload in `result_json` for the Gateway to re-parse).
    let reply_json = |status: &str, message: String, result_json: String| NodeEvent {
        node_id: command.node_id.clone(),
        request_id: command.request_id.clone(),
        status: status.to_string(),
        message,
        result_json: Some(result_json),
    };

    // ADR-073 / security: every agent-scoped command must carry a
    // well-formed UUID instance id BEFORE it reaches any filesystem,
    // process, or topic side effect — a spoofed/truncated id would
    // otherwise key install dirs and MQTT topics arbitrarily. `Ping`
    // is node-scoped and has no instance id.
    if let Some(instance_id) = agent_lifecycle_instance_id(command.command.as_ref())
        && AgentInstanceId::from_string(instance_id.to_string()).is_err()
    {
        return reply(
            "error",
            format!(
                "invalid instance_id '{instance_id}' for '{}' (expected a valid UUID, ADR-073)",
                command.request_id
            ),
        );
    }

    match command.command.as_ref() {
        Some(Command::Ping(_)) => reply("ok", "pong".to_string()),
        Some(Command::Start(cmd)) => {
            let mgr = process_manager(state, config, command, node_token).await;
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
                    reply(
                        "started",
                        format!("started '{}' (generation {generation})", cmd.instance_id),
                    )
                }
                Err(NodeError::AgentAlreadyRunning(id)) => {
                    // A committed, running unit — the intent is satisfied.
                    reply("already_running", format!("'{id}' already running"))
                }
                Err(NodeError::AgentStartInFlight(id)) => {
                    // Another start owns this instance right now. Not an
                    // error for the caller: it is coming up, and spawning
                    // a second process would break the instance identity.
                    reply("in_flight", format!("'{id}' is already starting"))
                }
                Err(e) => reply(
                    "error",
                    format!("start '{}' failed: {}", cmd.instance_id, e),
                ),
            }
        }
        Some(Command::Stop(cmd)) => {
            let mgr = process_manager(state, config, command, node_token).await;
            match mgr
                .stop_agent(&cmd.instance_id, &cmd.agent_id, state)
                .await
            {
                Ok(()) => {
                    state.read().await.save_snapshot(&config.home);
                    reply("stopped", format!("stopped '{}'", cmd.instance_id))
                }
                Err(NodeError::AgentNotRunning(id)) => {
                    // A stop is idempotent, but say which case it was.
                    reply("already_stopped", format!("'{id}' already stopped"))
                }
                Err(NodeError::AgentStopInFlight(id)) => {
                    reply("in_flight", format!("'{id}' is already stopping"))
                }
                Err(e) => reply(
                    "error",
                    format!("stop '{}' failed: {}", cmd.instance_id, e),
                ),
            }
        }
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
        Some(Command::EnsureAgents(cmd)) => {
            let mgr = process_manager(state, config, command, node_token).await;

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
            NodeEvent {
                node_id: command.node_id.clone(),
                request_id: command.request_id.clone(),
                status: if failed.is_empty() { "ok" } else { "partial" }.to_string(),
                message: format!(
                    "ensure_agents: {started} started, {already_running} already running, {} failed",
                    failed.len()
                ),
                result_json: Some(result),
            }
        }
        Some(Command::Uninstall(cmd)) => {
            let install_dir = config.packages_dir();
            // Scope the write lock to the synchronous mutation: the
            // retained-inventory clear publishes via the MQTT dispatcher
            // and must not run under the lock (a blocked publish would
            // stall every state reader — same class as the 261a8f77
            // reaper regression).
            let result = {
                let mut node = state.write().await;
                crate::package::uninstall::uninstall_package(
                    &cmd.instance_id,
                    &cmd.agent_id,
                    &install_dir,
                    &mut node,
                )
            };
            match result {
                Ok(()) => {
                    // Clear the retained inventory entry (ADR-055 §6.5) so
                    // the Gateway drops the agent from installed_agents.
                    // ADR-073: instance id is mandatory and UUID-validated
                    // at the command gate — no agent_id fallback.
                    let key = cmd.instance_id.clone();
                    let installed_topic = node_agent_installed_topic(&command.node_id, &key);
                    let _ = dispatcher::clear_installed_info(installed_topic).await;
                    reply("ok", format!("uninstalled '{}'", key))
                }
                Err(e) => reply("error", format!("uninstall '{}' failed: {}", cmd.agent_id, e)),
            }
        }
        Some(Command::SkillsImport(cmd)) => {
            // ADR-073: instance id is mandatory and UUID-validated at the
            // command gate — the agent id is display/package identity only.
            let key = cmd.instance_id.clone();
            let skills_dir = {
                let node = state.read().await;
                match node.installed_agents.get(&key) {
                    Some(info) => crate::package::skills::agent_skills_dir(&info.install_path),
                    None => {
                        return reply(
                            "error",
                            format!("skills_import '{}': agent not installed", key),
                        );
                    }
                }
            };
            match crate::package::skills::install_skill_package(
                std::path::Path::new(&cmd.zip_path),
                &skills_dir,
            ) {
                Ok(name) => reply("ok", format!("skill '{}' imported", name)),
                Err(e) => {
                    reply("error", format!("skills_import '{}' failed: {}", key, e))
                }
            }
        }
        Some(Command::Install(cmd)) => {
            // ADR-073 install atomicity: this handler only validates the
            // request shape and hands it to the node's single install
            // slot (Android `PackageManagerService` model). The gate's
            // worker performs the install — serialized across every
            // caller — and publishes the retained inventory entry.
            //
            // Source resolution: a Gateway-hosted download URL
            // (ADR-055 §3.2, asynchronous) or a node-local spooled path
            // (Phase 2b single-machine). Both converge on the shared
            // `install_package` path inside the executor.
            if cmd.local_path.is_empty() && cmd.package_url.is_empty() {
                return reply(
                    "error",
                    format!(
                        "install '{}': neither package_url nor local_path provided",
                        cmd.agent_id
                    ),
                );
            }
            // ADR-073: the instance identity is Gateway-issued and used
            // verbatim (on-disk directory + Runtime flag), so a
            // malformed one must be refused before it can reach the
            // queue — never after.
            let instance_id = match AgentInstanceId::from_string(cmd.instance_id.clone()) {
                Ok(id) => id,
                Err(e) => {
                    return reply(
                        "error",
                        format!("install '{}': invalid instance_id: {}", cmd.agent_id, e),
                    );
                }
            };
            let Some(gate) = state.read().await.install_gate() else {
                return reply(
                    "error",
                    "install gate not started (node not connected yet)".to_string(),
                );
            };

            let source = if cmd.local_path.is_empty() {
                acowork_core::install::InstallSource::registry(&cmd.package_url)
            } else {
                acowork_core::install::InstallSource::local_file(&cmd.local_path)
            };
            // ADR-059 §6: the gateway-side operation id travels as the
            // command's `request_id`, so the queued job is correlated
            // with the operation the caller is tracking.
            let operation_id = acowork_core::operation::OperationId::from(command.request_id.clone());
            let mut request = if cmd.ensure {
                acowork_core::install::InstallRequest::ensure(
                    operation_id,
                    cmd.agent_id.clone(),
                    instance_id,
                    source,
                )
            } else {
                acowork_core::install::InstallRequest::install(
                    operation_id,
                    cmd.agent_id.clone(),
                    instance_id,
                    source,
                )
            }
            .with_dev_mode(cmd.dev_mode);

            // Declarative requests resolve the existence precondition
            // before queueing: an instance already on this node needs no
            // queue slot at all (the gate re-checks after dequeue for
            // the instances that appear while queued).
            if cmd.ensure {
                let state = state.read().await;
                if let Some(existing) = install_exec::existing_instance_of(&state, &cmd.agent_id) {
                    request = request.with_already_installed(existing);
                }
            }

            // Reply status contract (mqtt::dispatch on the Gateway):
            // `in_progress` = the job is queued on the node's single
            // install slot, `ok`/`error` = terminal. A queued install
            // must NOT answer `ok` — that would complete the caller's
            // operation before anything was installed. The terminal
            // event follows from [`install_exec::NodeInstallOutcomeSink`]
            // once the gate has processed the job.
            match gate.admit(request).await {
                acowork_core::install::AdmitOutcome::Accepted { ticket, .. } => reply(
                    "in_progress",
                    format!(
                        "install queued for '{}' (instance {})",
                        ticket.agent_id, ticket.instance_id
                    ),
                ),
                acowork_core::install::AdmitOutcome::Coalesced { ticket, .. } => reply(
                    "in_progress",
                    format!(
                        "install already in progress for '{}' (instance {})",
                        ticket.agent_id, ticket.instance_id
                    ),
                ),
                acowork_core::install::AdmitOutcome::AlreadySatisfied { instance_id } => reply(
                    "ok",
                    format!(
                        "install '{}' already satisfied by instance {}",
                        cmd.agent_id, instance_id
                    ),
                ),
            }
        }
        Some(Command::Clone(cmd)) => {
            // Node-local clone (ADR-055 §6.6 L2-5): source and new agent
            // live on the same node, so the package directory is copied
            // directly (cross-machine memory export/import is a separate
            // §6.18 concern).
            let mode = match cmd.mode.as_str() {
                "full" => crate::package::clone::CloneMode::Full,
                _ => crate::package::clone::CloneMode::Skeleton,
            };
            let install_dir = config.packages_dir();
            // Scoped write lock: the retained-inventory publish below
            // must run without the state guard (261a8f77 class).
            let result = {
                let mut node = state.write().await;
                crate::package::clone::clone_agent(
                    &cmd.instance_id,
                    &cmd.agent_id,
                    &cmd.new_agent_id,
                    &cmd.new_name,
                    mode,
                    &install_dir,
                    &mut node,
                )
            };
            match result {
                Ok(info) => {
                    // Publish retained inventory so the Gateway aggregates
                    // the new agent into installed_agents (and registers
                    // cron via the install-completed is_new hook).
                    if let Some(entry) = crate::package::build_installed_info(&info) {
                        let installed_topic =
                            node_agent_installed_topic(&command.node_id, &info.instance_id);
                        let _ = dispatcher::publish_installed_info(installed_topic, entry).await;
                    }
                    let json = serde_json::json!({ "install_path": info.install_path }).to_string();
                    reply_json(
                        "ok",
                        format!(
                            "cloned '{}' -> '{}' (instance {})",
                            cmd.agent_id, cmd.new_agent_id, info.instance_id
                        ),
                        json,
                    )
                }
                Err(e) => reply("error", format!("clone '{}' failed: {}", cmd.agent_id, e)),
            }
        }
        Some(Command::Upgrade(cmd)) => {
            // ADR-055 §3.2/§6.6: upgrade from a Gateway-hosted download
            // URL or a node-local spooled path, then converge on
            // `upgrade_package`.
            let install_dir = config.packages_dir();
            let mut spooled: Option<std::path::PathBuf> = None;
            let source_path: std::path::PathBuf = if cmd.local_path.is_empty() {
                if cmd.package_url.is_empty() {
                    return reply(
                        "error",
                        format!(
                            "upgrade '{}': neither package_url nor local_path provided",
                            cmd.agent_id
                        ),
                    );
                }
                let tmp = std::env::temp_dir().join(format!(
                    "acowork-node-upgrade-{}-{}.bot",
                    std::process::id(),
                    uuid::Uuid::new_v4()
                ));
                match download_package(&cmd.package_url, &tmp, node_token).await {
                    Ok(()) => {
                        spooled = Some(tmp.clone());
                        tmp
                    }
                    Err(e) => {
                        return reply(
                            "error",
                            format!("upgrade '{}' download failed: {}", cmd.agent_id, e),
                        );
                    }
                }
            } else {
                std::path::PathBuf::from(&cmd.local_path)
            };

            // Scoped write lock; the upgraded entry is snapshotted under
            // the guard and the retained-inventory re-publish runs
            // outside it (261a8f77 lock-discipline class).
            let (result, upgraded_info) = {
                let mut node = state.write().await;
                let result = crate::package::upgrade::upgrade_package(
                    &cmd.instance_id,
                    &cmd.agent_id,
                    &source_path,
                    &install_dir,
                    &mut node,
                    cmd.dev_mode,
                );
                if let Some(tmp) = spooled {
                    let _ = std::fs::remove_file(&tmp);
                }
                // ADR-073: instance id is mandatory and UUID-validated at
                // the command gate — no agent_id fallback for the key.
                let key = cmd.instance_id.clone();
                let upgraded_info = node.installed_agents.get(&key).cloned();
                (result, upgraded_info)
            };

            match result {
                Ok(()) => {
                    // Republish retained inventory with the new version so
                    // the Gateway refreshes its installed_agents entry.
                    if let Some(info) = upgraded_info
                        && let Some(entry) = crate::package::build_installed_info(&info)
                    {
                        let installed_topic =
                            node_agent_installed_topic(&command.node_id, &info.instance_id);
                        let _ = dispatcher::publish_installed_info(installed_topic, entry).await;
                    }
                    reply("ok", format!("upgraded '{}'", cmd.agent_id))
                }
                Err(e) => reply("error", format!("upgrade '{}' failed: {}", cmd.agent_id, e)),
            }
        }
        Some(Command::PublishPrepare(cmd)) => {
            let mut node = state.write().await;
            match crate::package::publish::prepare_publish(
                &cmd.instance_id,
                cmd.clean,
                &mut node,
            ) {
                Ok(result) => {
                    let json = serde_json::to_string(&result).unwrap_or_else(|e| {
                        format!(r#"{{"error":"{}"}}"#, e)
                    });
                    reply_json(
                        "ok",
                        format!("publish prepare '{}' complete", cmd.instance_id),
                        json,
                    )
                }
                Err(e) => {
                    reply(
                        "error",
                        format!("publish prepare '{}' failed: {}", cmd.instance_id, e),
                    )
                }
            }
        }
        Some(Command::PublishBuild(cmd)) => {
            let output_dir = if cmd.output_dir.is_empty() {
                config.packages_dir()
            } else {
                std::path::PathBuf::from(&cmd.output_dir)
            };
            let key_dir = if cmd.key_dir.is_empty() {
                None
            } else {
                Some(std::path::Path::new(&cmd.key_dir))
            };
            let node = state.read().await;
            match crate::package::publish::build_package(
                &cmd.instance_id,
                &cmd.agent_id,
                &output_dir,
                cmd.sign,
                key_dir,
                &node,
            ) {
                Ok(result) => {
                    let json = serde_json::to_string(&result).unwrap_or_default();
                    reply_json("ok", format!("built '{}'", result.output_path), json)
                }
                Err(e) => {
                    reply("error", format!("publish build '{}' failed: {}", cmd.instance_id, e))
                }
            }
        }
        None => reply("error", "empty command payload".to_string()),
    }
}

/// Download a package from the Gateway registry URL to a local temp
/// path (ADR-055 §3.2). The caller owns cleanup of `dest`.
///
/// ADR-055 Phase 5a: when the node holds a node_token it is attached
/// as `X-ACowork-Node-Token` — the Gateway's package channel is
/// gated on that header when `mqtt.auth_enabled` is on.
pub(super) async fn download_package(
    url: &str,
    dest: &std::path::Path,
    node_token: Option<&str>,
) -> Result<(), NodeError> {
    let mut request = reqwest::Client::new().get(url);
    if let Some(token) = node_token {
        request = request.header("X-ACowork-Node-Token", token);
    }
    let bytes = request
        .send()
        .await
        .map_err(|e| NodeError::Mqtt(format!("download GET failed: {e}")))?
        .error_for_status()
        .map_err(|e| NodeError::Package(format!("download HTTP error: {e}")))?
        .bytes()
        .await
        .map_err(|e| NodeError::Package(format!("download read failed: {e}")))?;
    std::fs::write(dest, &bytes)
        .map_err(|e| NodeError::Package(format!("download write failed: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::mqtt_proto::{node_control_command, NodeControlCommand};

    use crate::state::SharedNodeState;
    use crate::test_support::{test_config, test_state, TEST_INSTANCE_ID};

    fn ping_command() -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-1".to_string(),
            command: Some(node_control_command::Command::Ping(Default::default())),
        }
    }

    fn start_command(instance_id: &str) -> NodeControlCommand {
        use acowork_core::mqtt_proto::NodeStart;
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-start".to_string(),
            command: Some(node_control_command::Command::Start(NodeStart {
                agent_id: "com.test.agent".to_string(),
                dev_mode: false,
                instance_id: instance_id.to_string(),
            })),
        }
    }

    #[tokio::test]
    async fn ping_answers_ok() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &ping_command(), None).await;
        assert_eq!(reply.status, "ok");
        assert_eq!(reply.message, "pong");
        assert_eq!(reply.request_id, "req-1");
    }

    #[tokio::test]
    async fn control_gate_rejects_malformed_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command("not-a-uuid"), None).await;
        // ADR-073: rejected at the gate — before any ProcessManager or
        // filesystem side effect — so the reply carries the validation
        // error, not a spawn attempt.
        assert_eq!(reply.status, "error");
        assert!(
            reply.message.contains("invalid instance_id"),
            "unexpected reply: {}",
            reply.message
        );
        assert!(reply.message.contains("not-a-uuid"));
    }

    #[tokio::test]
    async fn control_gate_rejects_empty_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command(""), None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"));
    }

    #[tokio::test]
    async fn lifecycle_instance_id_extraction_maps_all_agent_commands() {
        use acowork_core::mqtt_proto::NodeStop;
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.test.agent".to_string(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            ))),
            Some(TEST_INSTANCE_ID)
        );
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Stop(NodeStop {
                agent_id: "com.test.agent".to_string(),
                reason: String::new(),
                instance_id: TEST_INSTANCE_ID.to_string(),
            }))),
            Some(TEST_INSTANCE_ID)
        );
        // Node-scoped ping has no instance id → None.
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Ping(
                Default::default()
            ))),
            None
        );
    }

    #[tokio::test]
    async fn start_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-2".to_string(),
            command: Some(node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.example".to_string(),
                    dev_mode: false,
                    // ADR-073: valid instance id so the test exercises the
                    // real not-installed path, not the validation gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        // The agent is not installed on this empty node → error (not
        // `not_implemented`, which was the Phase 2a placeholder).
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn install_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-3".to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    // ADR-073: valid instance id — the test targets the
                    // missing-source validation, not the UUID gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    ensure: false,
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    // ── Install → gate admission (ADR-073 install atomicity) ─────────

    /// A gate with no worker running — the shape a handler test needs to
    /// observe *admission* without performing a real install.
    async fn gated_state() -> SharedNodeState {
        let state = test_state();
        state
            .write()
            .await
            .set_install_gate(crate::package::install_gate::InstallGate::new());
        state
    }

    fn install_command(
        instance_id: &str,
        agent_id: &str,
        local_path: &str,
        ensure: bool,
    ) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: agent_id.to_string(),
                    package_url: String::new(),
                    local_path: local_path.to_string(),
                    dev_mode: false,
                    instance_id: instance_id.to_string(),
                    ensure,
                },
            )),
        }
    }

    /// The install regression from the triple-install incident: the
    /// front-end may ask twice, but a declarative request for a package
    /// this node already holds must not queue a second copy.
    #[tokio::test]
    async fn ensure_for_an_installed_package_is_not_queued() {
        let state = gated_state().await;
        let config = test_config();
        let existing = uuid::Uuid::new_v4().to_string();
        state.write().await.add_installed(crate::state::InstalledAgent {
            instance_id: existing.clone(),
            agent_id: "com.test.agent".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "D:/tmp/sys".to_string(),
            manifest: acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.agent"
                version = "1.0.0"
                name = "Test"
                description = "t"
                author = "t"
                runtime_version = "0.1.0"
                [llm]
                provider = "openai"
                model = "gpt-4"
                "#,
            )
            .unwrap(),
        });

        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            true,
        );
        let reply = handle_command(&state, &config, &cmd, None).await;

        assert_eq!(reply.status, "ok");
        assert!(reply.message.contains("already satisfied"), "{}", reply.message);
        let gate = state.read().await.install_gate().unwrap();
        assert_eq!(gate.pending_len().await, 0);
        assert!(gate.is_idle().await);
    }

    fn ensure_command(instance_ids: &[String]) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::EnsureAgents(
                acowork_core::mqtt_proto::NodeEnsureAgents {
                    instance_ids: instance_ids.to_vec(),
                    dev_mode: false,
                },
            )),
        }
    }

    /// A slot for an instance this node is not spawning (adopted / fixture).
    fn running_slot(instance_id: &str) -> crate::state::AgentSlot {
        crate::state::AgentSlot {
            instance_id: instance_id.to_string(),
            agent_id: "com.test.agent".to_string(),
            pid: 4242,
            started_at: chrono::Utc::now(),
            workspace: "D:/tmp/ws".to_string(),
            dev_mode: false,
            debug_port: None,
            http_port: 19_900,
        }
    }

    /// The declarative command answers from the node's OWN table, and the
    /// answer is a report, not a verdict: an instance already tracked is
    /// `already_running` (not a second spawn), an untracked one that is not
    /// installed is a per-instance `failed` entry rather than a command
    /// failure, and replaying the same set changes nothing. That report is
    /// what the Gateway logs on a boot pass, so its shape is a contract.
    #[tokio::test]
    async fn ensure_agents_converges_against_the_nodes_own_table() {
        let state = test_state();
        let config = test_config();
        let up = uuid::Uuid::new_v4().to_string();
        let absent = uuid::Uuid::new_v4().to_string();
        assert!(
            state.read().await.track_running(running_slot(&up)),
            "fixture: the instance must be tracked before the command"
        );

        let reply = handle_command(
            &state,
            &config,
            &ensure_command(&[up.clone(), absent.clone()]),
            None,
        )
        .await;

        assert_eq!(reply.status, "partial");
        let result: serde_json::Value =
            serde_json::from_str(reply.result_json.as_deref().expect("result_json"))
                .expect("result_json is JSON");
        assert_eq!(result["already_running"], 1, "{result}");
        assert_eq!(result["started"], 0, "{result}");
        assert_eq!(result["failed"].as_array().expect("failed[]").len(), 1, "{result}");
        assert_eq!(result["failed"][0]["instance_id"], absent.as_str());
        assert!(
            result["failed"][0]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not installed"),
            "{result}"
        );

        // Level-triggered: the same command again is the same answer, and
        // the tracked instance is still the one tracked instance.
        let again =
            handle_command(&state, &config, &ensure_command(std::slice::from_ref(&up)), None).await;
        assert_eq!(again.status, "ok");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(again.result_json.as_deref().unwrap())
                .unwrap()["already_running"],
            1
        );
        assert_eq!(state.read().await.agent_count(), 1);
        assert_eq!(state.read().await.slot(&up).map(|s| s.pid), Some(4242));
    }

    /// One instance id is one install: a replayed command coalesces into
    /// the queued job instead of queueing a second one.
    #[tokio::test]
    async fn replayed_install_command_coalesces_into_the_queued_job() {
        let state = gated_state().await;
        let config = test_config();
        let instance = uuid::Uuid::new_v4().to_string();
        let cmd = install_command(&instance, "com.test.agent", "D:/tmp/pkg.bot", false);

        let first = handle_command(&state, &config, &cmd, None).await;
        let second = handle_command(&state, &config, &cmd, None).await;

        // `in_progress` (not `ok`) — the job is only queued; the
        // terminal event arrives from the outcome sink once the gate has
        // processed it.
        assert_eq!(first.status, "in_progress");
        assert!(first.message.contains("queued"), "{}", first.message);
        assert_eq!(second.status, "in_progress");
        assert!(second.message.contains("already in progress"), "{}", second.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 1);
    }

    /// ADR-073: two instance ids are two installs of one package — both
    /// are queued (serially), neither is refused.
    #[tokio::test]
    async fn two_instances_of_one_package_are_both_admitted() {
        let state = gated_state().await;
        let config = test_config();

        for _ in 0..2 {
            let cmd = install_command(
                &uuid::Uuid::new_v4().to_string(),
                "com.test.agent",
                "D:/tmp/pkg.bot",
                false,
            );
            let reply = handle_command(&state, &config, &cmd, None).await;
            assert_eq!(reply.status, "in_progress");
            assert!(reply.message.contains("queued"), "{}", reply.message);
        }

        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 2);
    }

    /// Without a gate there is no install slot, so the command must fail
    /// loudly rather than vanish into an unserviced queue.
    #[tokio::test]
    async fn install_before_the_gate_exists_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            false,
        );

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("install gate"), "{}", reply.message);
    }

    /// A malformed instance id is refused at admission — it must never
    /// reach the queue, where the landing directory is derived from it.
    #[tokio::test]
    async fn install_with_a_non_uuid_instance_is_refused() {
        let state = gated_state().await;
        let config = test_config();
        let cmd = install_command("com.test.agent", "com.test.agent", "D:/tmp/pkg.bot", false);

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"), "{}", reply.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 0);
    }

    #[tokio::test]
    async fn empty_command_answers_error() {        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-4".to_string(),
            command: None,
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn clone_source_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-clone".to_string(),
            command: Some(node_control_command::Command::Clone(
                acowork_core::mqtt_proto::NodeClone {
                    agent_id: "com.example".to_string(),
                    new_agent_id: "com.example.clone".to_string(),
                    mode: "skeleton".to_string(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    new_name: String::new(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn upgrade_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-upgrade".to_string(),
            command: Some(node_control_command::Command::Upgrade(
                acowork_core::mqtt_proto::NodeUpgrade {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    #[tokio::test]
    async fn publish_prepare_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-prepare".to_string(),
            command: Some(node_control_command::Command::PublishPrepare(
                acowork_core::mqtt_proto::NodePublishPrepare {
                    agent_id: "com.example".to_string(),
                    clean: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn publish_build_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-build".to_string(),
            command: Some(node_control_command::Command::PublishBuild(
                acowork_core::mqtt_proto::NodePublishBuild {
                    agent_id: "com.example".to_string(),
                    output_dir: String::new(),
                    sign: false,
                    key_dir: String::new(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }
}
