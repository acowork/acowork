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
