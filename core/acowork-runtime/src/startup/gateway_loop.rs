//! Phase D: announce ready and enter the main Gateway loop.
//!
//! ADR-033: MQTT-only mode (gRPC removed per ADR-034 §8 Phase 2).
//! ADR-034 §8 Phase 2-1: single dispatch table for InboundMessage.
//! ADR-034 §8 Phase 2-2: gRPC path removed.

use crate::cli::LogReloadHandle;
use crate::mcp_retry::RetryTick;
use crate::config::RuntimeConfig;
use crate::error::Result;
use crate::startup::context::{AgentBootContext, SessionBootContext};
use crate::startup::subsystems::SubsystemHandles;

use std::sync::Arc;

/// Phase D: notify Gateway that the agent is ready, then run the message loop.
///
/// This is the last phase of the startup sequence.  It runs until the
/// MQTT connection is closed or a fatal error occurs.
///
/// ADR-034 §8 Phase 2-2: gRPC path removed; `log_reload_handle` is no
/// longer used (was only consumed by `run_gateway_loop` for gRPC-era
/// log-level push from Gateway).
pub(crate) async fn phase_d_run(
    ctx: &mut AgentBootContext,
    session_ctx: SessionBootContext,
    handles: SubsystemHandles,
    config: &RuntimeConfig,
    _log_reload_handle: Option<LogReloadHandle>,
) -> Result<()> {
    let _span = tracing::info_span!("startup_phase_d").entered();

    let SessionBootContext {
        session_manager,
        committed_lines: _committed_lines,
    } = session_ctx;

    let SubsystemHandles {
        chunk_relay,
        mcp_startup_rx,
        mcp_runtime_tx,
        mcp_runtime_rx,
    } = handles;

    // ADR-033: MQTT control → session dispatch channel.
    let (mqtt_dispatch_tx, mqtt_dispatch_rx) = tokio::sync::mpsc::unbounded_channel();

    // ADR-033: Forward Runtime HTTP dispatch messages to the MQTT dispatch channel.
    if let Some(http_rx) = ctx.http_dispatch_rx.take() {
        let tx = mqtt_dispatch_tx.clone();
        tokio::spawn(async move {
            let mut rx = http_rx;
            while let Some(msg) = rx.recv().await {
                let _ = tx.send(msg);
            }
            tracing::info!("Runtime HTTP dispatch channel closed");
        });
    }

    // ADR-034 §8 Phase 2-1: ControlAction → InboundMessage via single mapper.
    // Replaces the legacy 11-arm match that wrapped every command in
    // SystemNotification { notification_type: ... }.
    let _mqtt_handle = ctx.control_rx.take().map(|ctrl_rx| {
        let tx = mqtt_dispatch_tx.clone();
        tokio::spawn(async move {
            let mut rx = ctrl_rx;
            while let Some((topic, payload)) = rx.recv().await {
                match crate::mqtt::control_handler::parse_control_payload(&topic, &payload) {
                    Some(action) => {
                        if let Some((session_id, msg)) = control_action_to_inbound(action)
                            && tx.send((session_id, msg)).is_err()
                        {
                            tracing::warn!(topic, "MQTT dispatch channel closed");
                        }
                    }
                    None => {
                        tracing::debug!(topic, "Failed to parse MQTT control payload");
                    }
                }
            }
        })
    });

    // ADR-034 §8 Phase 2-2: gRPC path removed. MQTT client is mandatory.
    if ctx.mqtt_client.is_none() {
        return Err(crate::error::RuntimeError::Config(
            "Phase D entered without MQTT client (gRPC path removed per ADR-034 §8 Phase 2)".into(),
        ));
    }

    tracing::info!("All subsystems ready, announcing via MQTT");
    // Lifecycle publisher: used by dispatch_inbound to push SessionCreated /
    // SessionDeleted events to the MQTT broker so the Desktop (and any other
    // subscriber) can update its session list without polling. Cloned cheaply.
    let lifecycle_publisher: crate::mqtt::MqttChunkPublisher =
        if let Some(ref mqtt) = ctx.mqtt_client {
            // Status first — `online` is the "TCP connection + AgentRegistry sees
            // us" signal that the Gateway uses for `online` tracking.
            // The `ready=true` signal was already published at the end of Phase A
            // (see `agent_init.rs::phase_a_init_agent`) so the Gateway could
            // start reverse-proxying Phase-A-ready endpoints (`/workspaces`,
            // `/workspaces/tree`) without waiting on Phase B/C and the workspace
            // FS watcher scan over potentially-large workspace roots. Re-publishing
            // `ready=true` here would be a no-op for the Gateway registry, but
            // skipping it keeps a single source of truth for the lifecycle signal.
            let _ = mqtt.publish_status(true).await;
            tracing::info!(
                "Phase D lifecycle publisher ready for agent={}",
                ctx.agent_id
            );
            crate::mqtt::MqttChunkPublisher::from_runtime_client(mqtt)
        } else {
            // Unreachable: checked above.
            return Err(crate::error::RuntimeError::Config(
                "lifecycle publisher: MQTT client disappeared".into(),
            ));
        };

    // Companion to `lifecycle_publisher`: re-publishes the retained
    // `acowork/agents/{id}/config` snapshot. The MCP-reconnect
    // branch in `mqtt_only_loop` calls this after
    // `connect_mcp_with_reconcile_and_filter` finishes so the
    // Desktop Tools panel refreshes the per-tool list / chevron
    // count without a tab remount (the previous workaround).
    let config_publisher: crate::mqtt::MqttAgentConfigPublisher =
        if let Some(ref mqtt) = ctx.mqtt_client {
            crate::mqtt::MqttAgentConfigPublisher::from_runtime_client(mqtt)
        } else {
            // Unreachable: same guard as `lifecycle_publisher` above.
            return Err(crate::error::RuntimeError::Config(
                "config publisher: MQTT client disappeared".into(),
            ));
        };

    // ADR-099: per-chat router state (one slot per Chat session). Lives as
    // long as the Runtime process: dropping it would only cost one rebuilt
    // history window per chat, but the per-chat serialization is what keeps
    // two turns of one chat from racing on the same anchor.
    let chat_sessions = Arc::new(crate::agent::chat_router::ChatSessionManager::new());

    // The Runtime's half of the acceptance protocol: every inbound Intent it
    // routes is answered back to the Gateway that published it, so a message
    // this process cannot route stops looking delivered (see
    // `agent::intent_accept`).
    let acceptance_reporter = crate::agent::intent_accept::AcceptanceReporter::new(
        config.agent_instance_id.clone(),
        config.gateway_host.as_deref().unwrap_or("127.0.0.1"),
        config.mqtt_password.clone().unwrap_or_default(),
    );

    let result = mqtt_only_loop(LoopDeps {
        session_manager: &session_manager,
        chat_sessions: &chat_sessions,
        lifecycle_publisher: &lifecycle_publisher,
        config_publisher: &config_publisher,
        mqtt_dispatch_rx,
        mcp_startup_rx,
        mcp_runtime_tx,
        mcp_runtime_rx,
        mcp_config_rx: ctx.mcp_notifier.subscribe(),
        instance_change_rx: ctx.instance_changes.subscribe(),
        identity_update_rx: ctx.identity_update_rx.take(),
        provider_update_rx: ctx.provider_update_rx.take(),
        embedding_update_rx: ctx.embedding_update_rx.take(),
        lsps_update_rx: ctx.lsps_update_rx.take(),
        work_dir: &config.work_dir,
        node_token: config.mqtt_password.as_deref(),
        acceptance: &acceptance_reporter,
    })
    .await;

    if let Some(handle) = chunk_relay {
        let _ = handle.await;
    }
    result
}

/// Apply one completed connect pass to the session, in the right order.
///
/// Two things must happen and they must happen *atomically*: the pass has to be
/// the newest one (a late result from an older pass would resurrect a failure a
/// newer pass already fixed), and then its outcome reaches the retry schedule
/// and the Tools panel. Both live inside the session lock, because `admit` and
/// `apply` are an await apart — a newer pass could otherwise be applied while
/// this one waits for the lock, and this one would then overwrite it.
///
/// Both result branches — startup and every later pass — go through here, so
/// the schedule sees each admitted pass exactly once.
async fn apply_mcp_pass(
    supervisor: &mut crate::mcp_retry::RetrySupervisor,
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    pass: crate::tools::mcp_manager::McpPass,
) {
    use crate::tools::mcp_manager::McpPass;

    let failed = pass.has_failures();
    let McpPass {
        id,
        registry,
        wrappers,
        specs,
        failures,
    } = pass;

    let mut session = session_manager.lock().await;
    if !supervisor.admit(id) {
        tracing::debug!(
            pass_id = id,
            "Dropping a stale MCP connect pass — a newer one was already applied"
        );
        return;
    }

    if let Some(scheduled) = supervisor.on_pass_finished(failed) {
        if scheduled.is_slow_phase() {
            tracing::warn!(
                failure_count = failures.len(),
                attempt = scheduled.attempt,
                retry_in_ms = scheduled.delay_ms,
                "MCP servers still failing — retrying on the slow probe schedule"
            );
        } else {
            tracing::warn!(
                failure_count = failures.len(),
                attempt = scheduled.attempt,
                retry_in_ms = scheduled.delay_ms,
                "MCP servers failed to connect — automatic retry armed"
            );
        }
        crate::mcp_status::mark_retry_scheduled(
            &failures,
            id,
            scheduled.attempt,
            scheduled.delay_ms,
        );
    }

    session.apply_mcp_connection_result(registry, wrappers, specs, failures);
}

/// Spawn one connect pass and deliver its result on `tx`.
///
/// Every path that reconnects on its own — MQTT config change, the panel's
/// retry, an automatic retry — goes through here, so they share the ADR-069
/// reconcile+filter funnel and differ only in *why* they ran.
fn spawn_mcp_connect(
    tx: &tokio::sync::mpsc::Sender<crate::tools::mcp_manager::McpPass>,
    work_dir: &std::path::Path,
    node_token: Option<&str>,
) {
    let merged = crate::agent_config::load_active_mcp_configs(work_dir);
    let tx = tx.clone();
    let reload_work_dir = work_dir.to_path_buf();
    // Owned so the spawned task outlives the `&str` borrow.
    let node_token = node_token.map(str::to_string);
    tokio::spawn(async move {
        // ADR-069: hot reload goes through the same reconcile+filter path as
        // startup — reconcile agent_mcp_tools.json against the live
        // tools/list, then expose only enabled tools.
        let pass = crate::tools::mcp_manager::connect_mcp_with_reconcile_and_filter(
            &reload_work_dir,
            &merged,
            node_token.as_deref(),
        )
        .await;
        let _ = tx.send(pass).await;
    });
}

/// ADR-034 §8 Phase 2-1: ControlAction → InboundMessage single mapper.
///
/// ADR-076 §决策 4: after the second wave of the HTTP migration this
/// mapper is nearly empty. The MQTT control channel now carries only
/// `Intent` (Gateway → Runtime: cron triggers, cross-agent messaging).
/// Every **user-initiated** action — chat, stop, continue, approval,
/// question_answer, cancel_tool, compress, and the session lifecycle
/// before them — arrives over the Gateway's authenticated HTTP API and
/// is injected directly into the dispatch channel by
/// `http::server::dispatch_session_action`, so it never passes through
/// `ControlAction` at all.
///
/// The mapper is exhaustive over `ControlAction` — adding a variant in
/// `control_handler.rs` triggers a compile error here, which is the point.
fn control_action_to_inbound(
    action: crate::mqtt::control_handler::ControlAction,
) -> Option<(String, crate::agent::inbound::InboundMessage)> {
    use crate::agent::inbound::{InboundMessage, IntentEnvelope};
    use crate::mqtt::control_handler::ControlAction;

    match action {
        // ── System ─────────────────────────────────────────────────────
        // Uses the empty session id to signal `dispatch_inbound` to route
        // through `session_manager` (system-level) rather than a session
        // task.
        ControlAction::IntentReceived {
            from,
            action,
            params_json,
            message_id,
            conversation_id,
            source_agent_session_id,
            source_chat_session_id,
            repo,
            session_config_json,
            kind,
            in_reply_to,
            status,
            has_human,
            chat_attachment_ids,
            chat_row_id,
            aware_users,
            interrupt,
        } => {
            let params: serde_json::Value =
                serde_json::from_str(&params_json).unwrap_or(serde_json::json!({}));
            Some((
                // Route to the sender-designated session when present
                // (design 27 §4.2.3 source_agent_session_id); otherwise the
                // empty id keeps the system-level path (cron).
                source_agent_session_id,
                InboundMessage::IntentMessage(Box::new(IntentEnvelope {
                    from,
                    action,
                    params,
                    message_id,
                    conversation_id,
                    source_chat_session_id,
                    repo,
                    session_config_json,
                    kind,
                    in_reply_to,
                    status,
                    has_human,
                    chat_attachment_ids,
                    chat_row_id,
                    aware_users,
                    interrupt,
                })),
            ))
        }
    }
}

/// ADR-033: MQTT-only gateway loop — no gRPC dependency.
///
/// Listens for MQTT control dispatch and MCP events. The actual
/// chat loop runs in session tasks; this loop just routes messages.
#[allow(clippy::too_many_arguments)]
/// Re-publish the retained `acowork/agents/{id}/config` snapshot.
///
/// The retained message is how the Runtime says "this agent's per-agent view is
/// stale, re-read it": the Desktop answers by re-fetching `/tools`,
/// `/mcp-tools`, `/skills` and the setup panel. Three things in this loop need
/// to say it — a config PUT elsewhere in the process, an MCP reconcile, and an
/// `self_evolve` write (ADR-124 §6) — and they must all say it the same way, so
/// the load/serialize/publish sequence lives here once.
///
/// Best-effort by contract: the on-disk file is authoritative for any reader
/// that re-fetches, so a read or publish failure is logged and swallowed rather
/// than propagated — a failed announcement must not take the loop down.
///
/// `what` names the caller in the log line, because "config unreadable" from an
/// MCP reconcile and from a skill install are different investigations.
async fn republish_retained_config(
    config_publisher: &crate::mqtt::MqttAgentConfigPublisher,
    work_dir: &std::path::Path,
    what: &str,
) {
    match crate::agent_config::load_agent_config(work_dir) {
        Ok(Some(cfg)) => {
            let config_json = serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".to_string());
            config_publisher.publish(config_json).await;
        }
        // Reachable only if no config was ever persisted: the first boot
        // materializes `name` + defaults into the file (session_init's
        // dirty-write), so a live instance always has one. Nothing to publish
        // means nothing to announce — the panels' own reads stay correct.
        Ok(None) => tracing::warn!(
            trigger = what,
            "agent_config.json absent — nothing to re-publish"
        ),
        Err(e) => tracing::warn!(
            trigger = what,
            error = %e,
            "could not load agent_config.json for the re-publish"
        ),
    }
}

/// Everything the MQTT-only loop runs on, bundled.
///
/// One argument instead of seventeen: the loop gains a parameter per new
/// outside signal (MCP config, instance change, identity, provider, embedding,
/// LSP, intent acceptance …), and a positional call site of that length stops
/// documenting itself — one `None` in the wrong slot type-checks into the
/// wrong branch and nothing names the field that was meant. Named fields also
/// make "this runtime has no such publisher" a statement at the call site
/// instead of a bare `None` at position eleven.
struct LoopDeps<'a> {
    session_manager: &'a Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    chat_sessions: &'a Arc<crate::agent::chat_router::ChatSessionManager>,
    lifecycle_publisher: &'a crate::mqtt::MqttChunkPublisher,
    /// Re-publishes the retained `acowork/agents/{id}/config` snapshot — the
    /// "your per-agent view is stale" signal the Desktop answers by re-fetching
    /// `/tools`, `/mcp-tools` and `/skills`.
    config_publisher: &'a crate::mqtt::MqttAgentConfigPublisher,
    mqtt_dispatch_rx: tokio::sync::mpsc::UnboundedReceiver<(
        String,
        crate::agent::inbound::InboundMessage,
    )>,
    mcp_startup_rx: Option<
        tokio::sync::mpsc::Receiver<crate::tools::mcp_manager::McpPass>,
    >,
    mcp_runtime_tx: tokio::sync::mpsc::Sender<crate::tools::mcp_manager::McpPass>,
    mcp_runtime_rx: tokio::sync::mpsc::Receiver<crate::tools::mcp_manager::McpPass>,
    /// ADR-069: rung by `self_evolve`'s MCP actions — answer is a reconnect.
    mcp_config_rx: tokio::sync::watch::Receiver<()>,
    /// ADR-124 §6: rung by any successful `self_evolve` write. Answering it is
    /// a retained re-publish, *not* an MCP reconnect — a skill install must not
    /// tear down live MCP connections.
    instance_change_rx: tokio::sync::watch::Receiver<()>,
    /// ADR-042: `acowork/global/user_profile` retained updates.
    identity_update_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<acowork_core::protocol::UserProfile>,
    >,
    /// ADR-033: `acowork/global/embedding_models` retained updates, so sessions
    /// rebuild their embedding provider in place.
    provider_update_rx: Option<tokio::sync::mpsc::UnboundedReceiver<crate::mqtt::client::ProviderUpdate>>,
    embedding_update_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::mqtt::client::EmbeddingUpdate>,
    >,
    /// ADR-055 §6.7 (Phase 4): the Node's LSP relay state. `None` without
    /// `--node-id` (standalone / Gateway-spawned) or without MQTT.
    lsps_update_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::mqtt::client::LspRelayUpdate>,
    >,
    work_dir: &'a str,
    /// ADR-076: the node_token the Node injected at spawn (carried on
    /// `--mqtt-password`). Threaded in only so the MCP hot-reload branch can
    /// authenticate to Gateway-hosted MCP (pm / doc) like the startup connect
    /// does. `None` standalone.
    node_token: Option<&'a str>,
    /// Design 27 §4.5 / plan D3: tells the Gateway whether each inbound Intent
    /// could be routed (`POST /api/intents/{id}/accept`). Without it a routing
    /// failure is visible only in this process's own log, while the sender's
    /// mailbox says `delivered`.
    acceptance: &'a crate::agent::intent_accept::AcceptanceReporter,
}

async fn mqtt_only_loop(deps: LoopDeps<'_>) -> Result<()> {
    let LoopDeps {
        session_manager,
        chat_sessions,
        lifecycle_publisher,
        config_publisher,
        mut mqtt_dispatch_rx,
        mut mcp_startup_rx,
        mcp_runtime_tx,
        mut mcp_runtime_rx,
        mut mcp_config_rx,
        mut instance_change_rx,
        mut identity_update_rx,
        mut provider_update_rx,
        mut embedding_update_rx,
        mut lsps_update_rx,
        work_dir,
        node_token,
        acceptance,
    } = deps;
    tracing::info!("MQTT-only gateway loop started");
    let work_dir = std::path::PathBuf::from(work_dir);

    // A server whose switch is on must heal itself: a connect that fails in
    // the seconds after a wake sees a network that does not exist yet, and
    // nothing used to retry it — the panel stayed dead until a human pressed
    // 连接 (2026-12-06, 3.5h). The startup pass is already in flight.
    let mut mcp_retry = crate::mcp_retry::RetrySupervisor::new();
    mcp_retry.note_pass_started();

    loop {
        tokio::select! {
            // ── ADR-034 §8 Phase 2-1: single dispatch table ────────────
            dispatch_result = mqtt_dispatch_rx.recv() => {
                match dispatch_result {
                    Some((session_id, msg)) => {
                        // A request owes the Gateway a routing verdict: the
                        // publish proved only that the bytes arrived. Reported
                        // off the loop (`spawn_report`) so a slow Gateway can
                        // never delay the next inbound message.
                        let receipt = match &msg {
                            crate::agent::inbound::InboundMessage::IntentMessage(env) => {
                                crate::agent::intent_accept::acceptance_target(env)
                            }
                            _ => None,
                        };
                        let outcome = dispatch_inbound(
                            session_manager,
                            chat_sessions,
                            lifecycle_publisher,
                            session_id,
                            msg,
                            &work_dir,
                            node_token.unwrap_or(""),
                        ).await;
                        if let Some(message_id) = receipt {
                            match &outcome {
                                Ok(()) => acceptance.spawn_report(message_id, true, String::new()),
                                Err(e) => acceptance.spawn_report(message_id, false, e.to_string()),
                            }
                        }
                        if let Err(e) = outcome {
                            tracing::warn!(error = %e, "MQTT dispatch failed");
                        }
                    }
                    None => break, // channel closed
                }
            }

            // Initial MCP auto-connect result
            mcp_result = async {
                match &mut mcp_startup_rx {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(pass) = mcp_result {
                    apply_mcp_pass(&mut mcp_retry, session_manager, pass).await;
                }
                mcp_startup_rx = None;
            }

            // Runtime MCP connect result
            mcp_runtime_result = mcp_runtime_rx.recv() => {
                if let Some(pass) = mcp_runtime_result {
                    apply_mcp_pass(&mut mcp_retry, session_manager, pass).await;
                    // MCP reconcile+filter (ADR-069) is now persisted
                    // into `agent_mcp_tools.json` — say "re-read", so the
                    // Desktop Tools panel refreshes `/mcp-tools` and shows
                    // the chevron + per-tool list without a tab remount.
                    republish_retained_config(config_publisher, &work_dir, "mcp-reconcile").await;
                }
            }

            // MCP config change notification
            _ = mcp_config_rx.changed() => {
                tracing::info!("MCP config change — reconnecting MCP servers (background)");
                // A fresh pass restarts the backoff: whatever was armed is
                // obsolete the moment someone asks for a connect on purpose.
                mcp_retry.reset();
                mcp_retry.note_pass_started();
                spawn_mcp_connect(&mcp_runtime_tx, &work_dir, node_token);
            }

            // An automatic retry of the last failed pass is due (mcp_retry).
            // With nothing armed this future is permanently pending, so the
            // branch costs one poll and nothing else.
            _ = crate::mcp_retry::wait_until(mcp_retry.deadline()) => {
                match mcp_retry.take_due(tokio::time::Instant::now()) {
                    RetryTick::Start(attempt) => {
                        tracing::info!(
                            attempt,
                            "MCP automatic retry — reconnecting MCP servers (background)"
                        );
                        spawn_mcp_connect(&mcp_runtime_tx, &work_dir, node_token);
                    }
                    // The pass we were waiting on never returned. Start a new
                    // one rather than wait forever on a task that may be gone;
                    // its late result is stale and gets dropped.
                    RetryTick::Abandoned => {
                        tracing::warn!(
                            since_ms = crate::mcp_retry::PASS_ABANDON_MS,
                            "Previous MCP connect pass never returned — starting a new one"
                        );
                        spawn_mcp_connect(&mcp_runtime_tx, &work_dir, node_token);
                    }
                    RetryTick::Postponed => {
                        tracing::debug!("MCP retry postponed: another connect pass is still running");
                        continue;
                    }
                    RetryTick::Idle => continue,
                }
            }

            // ADR-124 §6: the agent wrote its own instance layer (name, MCP,
            // skill). Re-publish the retained `acowork/agents/{id}/config`
            // snapshot so every Desktop surface watching it re-reads: the
            // Tools panel via `/tools` + `/mcp-tools`, the skill panel via
            // `/skills`. Without this branch a skill installed mid-conversation
            // is invisible until the panel remounts — which defeats the point of
            // making the write a built-in tool: it runs inside this process, so
            // it knows the instant the file lands.
            //
            // Same best-effort contract as the MCP path above: the on-disk file
            // is authoritative, a publish failure is logged and swallowed.
            _ = instance_change_rx.changed() => {
                republish_retained_config(config_publisher, &work_dir, "self-evolve-write").await;
            }

            // ADR-042: `acowork/global/user_profile` retained update →
            // SessionManager::update_user_identity → broadcast to all sessions.
            identity = async {
                match identity_update_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(profile) = identity {
                    tracing::info!(
                        user_id = %profile.user_id,
                        language = %profile.language,
                        "Applying acowork/global/user_profile update to SessionManager"
                    );
                    session_manager.lock().await.update_user_identity(Some(profile));
                }
            }

            // `acowork/global/providers` retained update →
            // SessionManager::update_global_provider_list → broadcast to all sessions.
            provider = async {
                match provider_update_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(update) = provider {
                    tracing::info!(
                        provider_count = update.provider_list.len(),
                        version = update.provider_list_version,
                        key_count = update.provider_key_vault.len(),
                        default_compact_count = update.default_fallback_models.len(),
                        "Applying acowork/global/providers update to SessionManager"
                    );
                    session_manager.lock().await.update_global_provider_list(
                        update.provider_list,
                        update.provider_list_version,
                        update.provider_key_vault,
                        update.default_fallback_models,
                    );
                }
            }

            // ADR-033: `acowork/global/embedding_models` retained update →
            // SessionManager::handle_embedding_config_update → broadcast
            // UpdateEmbedConfig to every session so they rebuild their
            // embedding provider in-place (embed sidecar became ready, or
            // the active model/dimension switched).
            embedding = async {
                match embedding_update_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(update) = embedding {
                    tracing::info!(
                        endpoint = %update.endpoint,
                        model_id = %update.model_id,
                        dimension = update.dimension,
                        "Applying acowork/global/embedding_models update to SessionManager"
                    );
                    session_manager
                        .lock()
                        .await
                        .handle_embedding_config_update(
                            update.endpoint,
                            update.model_id,
                            update.dimension,
                            update.provider_id,
                            update.api_key,
                        );
                }
            }

            // ADR-055 §6.7 (Phase 4): node LSP relay state change →
            // SessionManager::handle_lsp_relay_update → register /
            // unregister the `codebase` tool in every session.
            lsps = async {
                match lsps_update_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(update) = lsps {
                    tracing::info!(
                        endpoint = update.endpoint.as_deref().unwrap_or("<none>"),
                        "Applying node LSP relay update to SessionManager"
                    );
                    session_manager
                        .lock()
                        .await
                        .handle_lsp_relay_update(update.endpoint);
                }
            }
        }
    }

    tracing::info!("MQTT-only gateway loop ended");
    Ok(())
}

/// ADR-034 §8 Phase 2-1: single dispatch table for `InboundMessage`.
///
/// One arm per `InboundMessage` variant — no notification_type string
/// parsing, no SystemNotification re-mapping for control commands.
///
/// Routes:
/// - `UserMessage` / `Stop` / `ContinueExecution` / `ApprovalDecision` /
///   `QuestionAnswer` / `UserOperation` / `IntentMessage` → session task inbox
/// - `CompressAction` → `SessionMessage::CompressAction(CompressionAction)`
///   with explicit CompressType i32 → CompressionAction mapping
///   (1=SUMMARY → CompressSummary; ADR-052 removed TOOL_RESULTS because
///   tool-result compression is retired)
/// - `SystemNotification` → legacy fallback (Phase 7: no longer produced by control path)
///
/// Session lifecycle (create / open / close / delete / retitle / model /
/// reasoning / workspace) has no arm here on purpose: those are HTTP-only
/// (ADR-076 §决策 4), because an MQTT control message carries no identity
/// for the Runtime to authorize. The proto fields are deleted too, so the
/// capability is unrepresentable rather than checked.
async fn dispatch_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    chat_sessions: &Arc<crate::agent::chat_router::ChatSessionManager>,
    lifecycle_publisher: &crate::mqtt::MqttChunkPublisher,
    session_id: String,
    msg: crate::agent::inbound::InboundMessage,
    work_dir: &std::path::Path,
    node_token: &str,
) -> crate::error::Result<()> {
    use crate::agent::inbound::InboundMessage;
    use crate::agent::loop_::CompressionAction;
    use crate::agent::session::SessionMessage;
    use crate::cancellation::{CancellationReason, StopSource};
    use crate::error::RuntimeError;

    // ── System-level (session_id empty) ─────────────────────────────
    if session_id.is_empty() {
        return match msg {
            InboundMessage::IntentMessage { .. } => {
                // Design 27 §3.2: an Intent with no designated session is
                // still addressed to an intent context, not to "the system".
                // Route it through the receiver-private registry (chat /
                // conv / one-shot message key) so it gets an execution
                // session instead of being dropped.
                route_intent_inbound(
                    session_manager,
                    chat_sessions,
                    "",
                    msg,
                    work_dir,
                    node_token,
                )
                .await
            }
            // ── ADR-052 §3.5: agent-level config mutations are
            //    GLOBAL, not per-session. Route through SessionManager
            //    so the shared template, the runtime_overrides cache,
            //    every active SessionTask's ContextBuilder, and every
            //    mid-execution AgentLoop all see the change in one
            //    shot. The session-level arm below mirrors this for
            //    defensive uniformity (any per-session producer gets
            //    the same global policy).
            //
            //    The HTTP layer (`http::server::dispatch_agent_level_config`)
            //    produces system-level messages; MQTT producers should
            //    too. Either way, the policy at this table is
            //    "config mutations are agent-scoped".
            InboundMessage::UserOperation(crate::agent::inbound::UserOp::UpdateRuntimeConfig(
                overrides,
            )) => {
                let failed = session_manager
                    .lock()
                    .await
                    .apply_runtime_config_override(&overrides);
                if !failed.is_empty() {
                    tracing::warn!(
                        failed_sessions = failed.len(),
                        "system-level UpdateRuntimeConfig: some sessions missed the broadcast (likely closed)"
                    );
                }
                Ok(())
            }
            InboundMessage::UpdateBuiltinTools { entries } => {
                session_manager
                    .lock()
                    .await
                    .apply_builtin_tools_enabled(&entries);
                Ok(())
            }
            // ADR-063 §3.7.6: main-dialog system prompt hot-reload. Same
            // agent-scoped policy as UpdateRuntimeConfig / UpdateBuiltinTools:
            // route through SessionManager so the shared template AND every
            // active session's ContextBuilder are updated in one shot.
            InboundMessage::UpdateSystemPrompt { system_prompt } => {
                session_manager
                    .lock()
                    .await
                    .apply_system_prompt(&system_prompt);
                Ok(())
            }
            // ADR-094: Progressive-mode skills summary hot-reload.
            // Same agent-scoped policy as `UpdateSystemPrompt` —
            // the skills summary is part of the agent template, not
            // per-session, so the SessionManager owns the broadcast.
            // `None` clears the section (Manual mode hot-toggle).
            InboundMessage::UpdateSkillRegistry { registry } => {
                session_manager.lock().await.apply_skill_registry(registry);
                Ok(())
            }
            InboundMessage::UpdateSkillInstructions { instructions } => {
                session_manager
                    .lock()
                    .await
                    .apply_skill_instructions(instructions.as_deref());
                Ok(())
            }
            other => Err(RuntimeError::Config(format!(
                "system-level dispatch: unsupported variant {:?}",
                std::mem::discriminant(&other)
            ))),
        };
    }

    // ── Session-level: single dispatch table ─────────────────────────
    match msg {
        // ① User chat message → session task inbox
        InboundMessage::UserMessage(text) => {
            forward_to_session_inbound(
                session_manager,
                lifecycle_publisher,
                &session_id,
                "user_message",
                work_dir,
                InboundMessage::UserMessage(text),
            )
            .await
        }

        // ② Stop signal → session task inbox
        InboundMessage::Stop { reason } => {
            // ADR-044 §4.5: flip the session's **current request's** `CancelHandle`
            // *before* forwarding so any currently-blocked `tokio::select!`
            // branch on the session wakes immediately. The handle's level-
            // triggered `Notify` + `AtomicU8` state means the cancel takes
            // effect on the next checkpoint even if the session task is
            // mid-await on something *other* than a Notify — notably inside
            // `provider.chat_stream().await` while establishing a TCP/TLS
            // connection (the TTFT stop bug, ADR §1.3, §4.4).
            //
            // `session_manager.lock().await.cancel_handle(&session_id)` reads through the
            // `Arc<parking_lot::Mutex<CancelHandle>>` slot, so we always
            // target the *current* request's generation — never a stale
            // clone from session creation time (the §4.5 guarantee).
            //
            // We deliberately call `cancel()` regardless of whether the
            // session is currently registered in `cancel_handles`:
            // `None` simply means the session has already been evicted or
            // closed, in which case the cancel is a no-op (no panic, just a
            // debug log) and the subsequent `forward_to_session_inbound`
            // call will surface the same eviction as a structured error.
            // NOTE(deadlock): the cancel handle and the agent_id MUST be
            // hoisted out of the `match` scrutinee. The scrutinee temporary
            // (`MutexGuard`) lives until the end of the whole `match`
            // expression, so re-locking `session_manager` inside a match
            // arm self-deadlocks on the non-reentrant `tokio::sync::Mutex`.
            // This exact bug froze the entire MQTT control plane (Stop /
            // CreateSession / ChatMessage all silently queued) while the
            // session kept running - see the 2026-08-20 incident.
            let agent_id = session_manager.lock().await.agent_id().to_string();
            let cancel_handle = session_manager.lock().await.cancel_handle(&session_id);
            match cancel_handle {
                Some(handle) => {
                    handle.cancel(CancellationReason::UserStop {
                        source: StopSource::ChatPanel {
                            agent_id,
                            session_id: session_id.clone(),
                        },
                        reason: reason.clone(),
                    });
                    tracing::info!(
                        session_id = %session_id,
                        reason = %reason,
                        "ADR-044 §4.5: cancellation handle fired for MQTT Stop signal"
                    );
                }
                None => {
                    tracing::debug!(
                        session_id = %session_id,
                        "Stop signal: no cancel handle registered (session evicted?)"
                    );
                }
            }
            forward_to_session_inbound(
                session_manager,
                lifecycle_publisher,
                &session_id,
                "stop",
                work_dir,
                InboundMessage::Stop { reason },
            )
            .await
        }

        // ③ Continue execution → session task inbox
        InboundMessage::ContinueExecution { reason, .. } => {
            forward_to_session_inbound(
                session_manager,
                lifecycle_publisher,
                &session_id,
                "continue_execution",
                work_dir,
                InboundMessage::ContinueExecution {
                    session_id: session_id.clone(),
                    reason,
                },
            )
            .await
        }

        // ④ Approval decision → session task inbox
        InboundMessage::ApprovalDecision {
            request_id,
            approved,
            allow_all_session,
            reason,
            ..
        } => {
            forward_to_session_inbound(
                session_manager,
                lifecycle_publisher,
                &session_id,
                "approval_decision",
                work_dir,
                InboundMessage::ApprovalDecision {
                    session_id: session_id.clone(),
                    request_id,
                    approved,
                    allow_all_session,
                    reason,
                },
            )
            .await
        }

        // ⑤ Question answer → session task inbox
        InboundMessage::QuestionAnswer {
            request_id, answer, ..
        } => {
            forward_to_session_inbound(
                session_manager,
                lifecycle_publisher,
                &session_id,
                "question_answer",
                work_dir,
                InboundMessage::QuestionAnswer {
                    session_id: session_id.clone(),
                    request_id,
                    answer,
                },
            )
            .await
        }

        // ⑥ UserOperation (StopLoop, ContinueLoop, ApprovalDecision, QuestionAnswer)
        //
        // `UpdateRuntimeConfig` is an agent-level config mutation and is
        // routed globally through `SessionManager::apply_runtime_config_override`
        // (see the system-level arm above for the canonical path; this
        // arm is defensive uniformity - any per-session producer
        // targeting a single session_id gets the same global policy
        // because config mutations are agent-scoped).
        InboundMessage::UserOperation(op) => match op {
            crate::agent::inbound::UserOp::UpdateRuntimeConfig(overrides) => {
                let failed = session_manager
                    .lock()
                    .await
                    .apply_runtime_config_override(&overrides);
                if !failed.is_empty() {
                    tracing::warn!(
                        failed_sessions = failed.len(),
                        "per-session UpdateRuntimeConfig: some sessions missed the broadcast (likely closed)"
                    );
                }
                Ok(())
            }
            _ => {
                forward_to_session_inbound(
                    session_manager,
                    lifecycle_publisher,
                    &session_id,
                    "user_operation",
                    work_dir,
                    InboundMessage::UserOperation(op),
                )
                .await
            }
        },

        // ⑦ IntentMessage → receiver-side session routing (design 27 §4.2.3:
        // the wire addresses the intent context; which execution session
        // answers is the receiving agent's private decision).
        msg @ InboundMessage::IntentMessage { .. } => {
            route_intent_inbound(
                session_manager,
                chat_sessions,
                &session_id,
                msg,
                work_dir,
                node_token,
            )
            .await
        }

        // ── ADR-034 §8 Phase 2 control commands ───────────────────────
        //
        // ⑧ close_session, ⑨ update_session_title, ⑩/⑪ enable_notify /
        // disable_notify are gone. The session-scoped ones are HTTP-only
        // now (ADR-076 §决策 4) — an MQTT control message carries no
        // identity, so the Runtime cannot authorize it; notify suppression
        // was retired by ADR-035 Phase 3 (push drives all streaming).
        // Their proto fields are deleted as well, so this is not a runtime
        // check that could regress — the commands cannot be expressed.
        //
        // ⑫ CompressAction — explicit CompressType i32 → CompressionAction mapping
        // (Phase 2-7: two paths must not cross).
        // CompressType::SUMMARY (1)     → CompressionAction::CompressSummary
        // Anything else is rejected (forwarded to session_task which emits an error).
        InboundMessage::CompressAction { compress_type, .. } => {
            // ADR-083: compress_type = 3 cancels the in-flight compaction.
            //
            // This MUST be dispatched HERE, not forwarded to the session
            // inbox like the other compress types: while a compaction runs the
            // session task is blocked inside `compact_history_if_needed().await`,
            // so an inbox message would sit unread until the very thing we are
            // trying to cancel had already finished. Firing the shared handle
            // directly wakes the compaction's `tokio::select!` on the next poll
            // (same pattern as the Stop arm above).
            if compress_type == 3 {
                // NOTE(deadlock): hoist the handle + agent_id out of the match
                // scrutinee. The guard temporary would live until the end of
                // the whole match expression and re-locking inside an arm
                // self-deadlocks on the non-reentrant `tokio::sync::Mutex`
                // (see the Stop arm's 2026-08-20 incident note).
                let agent_id = session_manager.lock().await.agent_id().to_string();
                let handle = session_manager
                    .lock()
                    .await
                    .compaction_cancel_handle(&session_id);
                match handle {
                    Some(handle) => {
                        handle.cancel(CancellationReason::UserStop {
                            source: StopSource::ChatPanel {
                                agent_id,
                                session_id: session_id.clone(),
                            },
                            reason: "cancel compaction".to_string(),
                        });
                        tracing::info!(
                            session_id = %session_id,
                            "ADR-083: compaction cancel handle fired (compress_type=3)"
                        );
                    }
                    None => {
                        tracing::debug!(
                            session_id = %session_id,
                            "compress_type=3: no compaction cancel handle registered (session evicted?)"
                        );
                    }
                }
                return Ok(());
            }
            let action = match compress_type {
                1 => CompressionAction::CompressSummary,
                other => {
                    return Err(RuntimeError::Config(format!(
                        "CompressAction: invalid compress_type {} (expected 1=SUMMARY or 3=CANCEL)",
                        other
                    )));
                }
            };
            session_manager
                .lock()
                .await
                .send_to_session(&session_id, SessionMessage::CompressAction(action))
                .map_err(|e| RuntimeError::Config(format!("CompressAction: {}", e)))
        }

        // ⑫c RetryTurn — plan D5: re-run the last turn in place.
        //
        // Routed to the SESSION TASK's channel, not the session inbox: a retry
        // is only ever asked for when the session is idle (the failure already
        // ended the turn), and a message left on the loop's inbound channel would
        // be drained by the next unrelated run and injected into history as a
        // stray user message instead of running anything.
        InboundMessage::RetryTurn { .. } => session_manager
            .lock()
            .await
            .send_to_session(&session_id, SessionMessage::RetryTurn)
            .map_err(|e| RuntimeError::Config(format!("RetryTurn: {}", e))),

        // ⑫b UpdateBuiltinTools - ADR-029/ADR-052: agent-level builtin tool
        // enabled mutation. Routed globally through
        // `SessionManager::apply_builtin_tools_enabled` so sessions
        // created AFTER this PUT inherit the new enabled flags (the
        // template is CoW-synced) and every active session's
        // dispatch list + LLM tool_definitions are rebuilt atomically.
        // See the system-level arm above for the canonical routing;
        // this is defensive uniformity.
        InboundMessage::UpdateBuiltinTools { entries } => {
            session_manager
                .lock()
                .await
                .apply_builtin_tools_enabled(&entries);
            Ok(())
        }

        // ADR-063 §3.7.6: main-dialog system prompt hot-reload. Defensive
        // uniformity — any per-session producer targeting a single
        // session_id gets the same global policy (system prompt is
        // agent-scoped, not session-scoped).
        InboundMessage::UpdateSystemPrompt { system_prompt } => {
            session_manager
                .lock()
                .await
                .apply_system_prompt(&system_prompt);
            Ok(())
        }

        // ADR-094: same defensive uniformity as `UpdateSystemPrompt`
        // — even a per-session routing key routes through the
        // SessionManager because the skills summary is agent-scoped.
        InboundMessage::UpdateSkillRegistry { .. } => Err(RuntimeError::Config(
            "UpdateSkillRegistry requires system-level dispatch".to_string(),
        )),
        InboundMessage::UpdateSkillInstructions { instructions } => {
            session_manager
                .lock()
                .await
                .apply_skill_instructions(instructions.as_deref());
            Ok(())
        }

        // ⑭ ChatMessage → SessionMessage::ChatMessage (from MQTT SendMessage)
        InboundMessage::ChatMessage {
            content,
            message_id,
            chat_trigger_row_id,
            command,
            params_json,
            answerable_by,
            speaker,
            interrupt,
        } => {
            // Parse params_json to extract attached_items (ADR-046 replaces
            // the prior document_ids + content_parts + attached_context
            // fields).
            //
            // ADR-046: `attached_items` is a strongly-typed discriminated
            // union array. Each item carries a `"type"` tag matching the
            // `AttachedItem` serde enum. Legacy `document_ids` and
            // `attached_context` from old desktop clients are NOT accepted
            // — there is no compatibility layer per ADR §4.
            let mut active_skill: Option<String> = None;
            let mut attached_items: Option<Vec<acowork_core::protocol::AttachedItem>> = None;
            let mut content_parts: Option<Vec<acowork_core::providers::traits::ContentPart>> = None;

            if !params_json.is_empty()
                && let Ok(params) = serde_json::from_str::<serde_json::Value>(&params_json)
            {
                if let Some(items) = params.get("attached_items").and_then(|v| v.as_array()) {
                    let parsed: Vec<acowork_core::protocol::AttachedItem> = items
                        .iter()
                        .filter_map(|d| {
                            serde_json::from_value::<acowork_core::protocol::AttachedItem>(
                                d.clone(),
                            )
                            .ok()
                        })
                        .collect();
                    if !parsed.is_empty() {
                        attached_items = Some(parsed);
                    }
                }
                if let Some(parts) = params.get("content_parts").and_then(|v| v.as_array()) {
                    let parsed: Vec<acowork_core::providers::traits::ContentPart> = parts
                        .iter()
                        .filter_map(|p| serde_json::from_value(p.clone()).ok())
                        .collect();
                    if !parsed.is_empty() {
                        content_parts = Some(parsed);
                    }
                }
            }

            // Per-turn skill injection: the frontend sends only the skill
            // NAME in `command`; the runtime owns the instructions (the
            // agent's SkillRegistry, loaded Phase A / injected Phase B).
            // Resolve here so skill content is never trusted to the client.
            if !command.is_empty() {
                let resolved = session_manager
                    .lock()
                    .await
                    .resolve_skill_instructions(&command);
                match resolved {
                    Some(instructions) => {
                        tracing::info!(
                            session_id = %session_id,
                            skill = %command,
                            skill_len = instructions.len(),
                            "ChatMessage: resolved skill command → instructions"
                        );
                        active_skill = Some(instructions);
                    }
                    None => tracing::warn!(
                        session_id = %session_id,
                        command = %command,
                        "ChatMessage: command did not match any loaded skill, ignoring"
                    ),
                }
            }

            // ADR-038 / ADR-100 Rev. 8: the turn needs an **Active**
            // session — the message goes to the in-memory session task, and a
            // session that is only on disk has no task.
            //
            // Reopening is the **write path's** job (`post_send_message`
            // calls `ensure_session_active` on its own request task), not
            // this funnel's: resuming a session reads its whole transcript
            // off disk, and this arm runs inline on the single MQTT/HTTP
            // dispatch loop — a disk-bound resume here would head-of-line
            // block every other inbound message of this Runtime. So the check
            // below is deliberately cheap (`contains_key`).
            //
            // The check and the handoff share one lock on purpose: between two
            // separate critical sections an idle eviction can land, and its
            // only symptom would be a bare "Session not found" with no event —
            // exactly the silent drop `session_not_opened` exists to prevent.
            //
            // One-step send: `interrupt` means "the human was looking at a
            // running turn and wants this message to take effect now". The
            // ordering that makes it safe — capture the running generation,
            // hand the message over, abort only on a successful handoff — is
            // owned by `SessionManager::send_to_session_superseding`, next to
            // the two maps it reads. This arm only chooses the delivery
            // primitive; it does not sequence the abort itself.
            {
                let mut guard = session_manager.lock().await;
                if !guard.is_session_active(&session_id) {
                    let reason = not_opened_reason(&guard, &session_id, work_dir);
                    tracing::warn!(
                        session_id = %session_id,
                        reason,
                        "ChatMessage: session is not Active — forwarding SessionNotOpened"
                    );
                    spawn_session_not_opened(
                        lifecycle_publisher,
                        &session_id,
                        "chat_message",
                        reason,
                    );
                    return Err(RuntimeError::Config(format!(
                        "session not Active ({}): {}",
                        reason, session_id
                    )));
                }
                let message = SessionMessage::ChatMessage {
                    content,
                    message_id: message_id.clone(),
                    chat_trigger_row_id,
                    active_skill,
                    attached_items,
                    content_parts,
                    // Written straight against the execution surface: no
                    // Chat row precedes it, so there is nothing to thread
                    // a card under (ADR-100 Rev. 8 / D14). The session's
                    // own chat binding still supplies the chat and the
                    // caller supplies who can answer, so `session_task`
                    // completes the surface there — the reference row and
                    // any interactive card land on it (ADR-106 Rev. 6).
                    // ADR-106 D2: the round id is derived from this turn's
                    // own inbound id, which is the same value `run()` will
                    // mint, so the surface names the round even for a loop
                    // with no conversation writer.
                    // ADR-106 §2.2 availability gate, the honest form:
                    // this transport carries a message a VERIFIED HUMAN
                    // ACCOUNT wrote (the HTTP `/messages` action's
                    // Gateway-checked caller uid, the same value
                    // `answerable_by` holds). A non-empty caller uid is
                    // therefore a human participant of the chat this
                    // turn is accountable to — `Some(true)`. An empty
                    // uid (no account system) stays answerable-by nobody,
                    // so the card gate fails closed on `card_target`
                    // alone and `has_human` must not claim otherwise.
                    // This was `None`, and `None` was a lie with a
                    // symptom: the iteration-limit branch requires
                    // `Some(true)` to park the round on a pause card, so
                    // every chat turn that hit the limit fell through to
                    // the legacy indefinite `Paused` — a card the
                    // execution surface shows and the Chat never learns
                    // of (the "no Continue button in the block" defect).
                    surface: crate::agent::intent_turn::TurnSurface::new(
                        String::new(),
                        &message_id,
                        &answerable_by,
                        Some(!answerable_by.is_empty()),
                    ),
                    speaker,
                };
                // `interrupt` only picks the delivery primitive, and it is
                // resolved through the SAME origin ceiling the routed Intent
                // transports use (`RoutedIntent::resolve`): a human Chat turn
                // takes effect now unless the sender explicitly asked to queue.
                // One absent-default across both transports — a producer that
                // omits the field cannot regress to the queue here while the
                // Intent path interrupts. The ordering that keeps the abort off
                // this message's own turn — capture the generation, hand off,
                // abort only on success — belongs to
                // `send_to_session_superseding`, not to this routing arm.
                let sent = if acowork_core::intent::TurnOrigin::Chat
                    .policy()
                    .supersedes(interrupt)
                {
                    guard.send_to_session_superseding(&session_id, message)
                } else {
                    guard.send_to_session(&session_id, message)
                };
                if let Err(e) = sent {
                    // The task can also vanish between the check above and this
                    // handoff. When that is what happened, the human's words are
                    // gone either way — publish the same event so the client can
                    // say so and offer a reopen instead of surfacing an error
                    // that explains nothing.
                    if !guard.is_session_active(&session_id) {
                        let reason = not_opened_reason(&guard, &session_id, work_dir);
                        tracing::warn!(
                            session_id = %session_id,
                            reason,
                            "ChatMessage: session vanished before the handoff — forwarding SessionNotOpened"
                        );
                        spawn_session_not_opened(
                            lifecycle_publisher,
                            &session_id,
                            "chat_message",
                            reason,
                        );
                    }
                    return Err(RuntimeError::Config(format!("ChatMessage: {}", e)));
                }
            }
            Ok(())
        }

        // ── Legacy fallback (Phase 7: no longer produced by control path) ──
        InboundMessage::SystemNotification {
            notification_type, ..
        } => {
            tracing::warn!(
                notification_type,
                "SystemNotification received at session level — no longer expected (Phase 7 cleanup)"
            );
            Ok(())
        }
    }
}

/// Design 27 §3.2/§6.1: resolve the execution session that owns an inbound
/// Intent on THIS agent and deliver it as a turn trigger.
///
/// - `request`: the designated session id is the *sender's* — meaningless
///   here. Route via the receiver-private registry keyed on the intent
///   context (chat session > conversation > one-shot message id), creating
///   a fresh session when the context is new or its session has closed.
/// - `response`: the designated session id is the initiator's own session
///   (the Gateway read it back from the mailbox). Use it when it is still
///   open; otherwise fall back to the registry keyed on the conversation.
///
/// Delivery is always `SessionMessage::Intent` — unlike a bare
/// `InboundMessage`, it starts a turn even when the session task is idle
/// (a mid-turn injection would otherwise sit unread in the loop channel).
///
/// ADR-099: a human `user_message` from a Chat session is a router turn, and a
/// router turn is never executed here — this function only queues it (see
/// [`spawn_chat_router_drain`]). Everything else, and every Chat message while
/// the router is switched off, goes straight through
/// [`route_intent_legacy`] on this task.
#[allow(clippy::too_many_arguments)]
async fn route_intent_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    chat_sessions: &Arc<crate::agent::chat_router::ChatSessionManager>,
    designated_session_id: &str,
    msg: crate::agent::inbound::InboundMessage,
    work_dir: &std::path::Path,
    node_token: &str,
) -> crate::error::Result<()> {
    use crate::agent::inbound::InboundMessage;
    use crate::error::RuntimeError;

    let InboundMessage::IntentMessage(env) = msg else {
        return Err(RuntimeError::Config(
            "route_intent_inbound called with a non-intent message".to_string(),
        ));
    };

    // ADR-106 D6 rev. 2026-11-12: a click on a live `exec_session_route_confirm`
    // card is the parked turn's tool result, not a new routing question. The
    // claim runs BEFORE every ladder level — level 1 would otherwise serve the
    // "continue" click as an ordinary addressed turn (the click carries
    // `targetSession`), delivering the message a second time while the parked
    // turn waits out its timeout beside it. A claimed envelope is consumed
    // here: the parked turn delivers the human's original message itself
    // (confirmed: straight into the named session; refused: through the model,
    // which writes the new session's brief). No live card, a different row, or
    // an envelope with no address claims nothing — the unchanged ladder
    // follows, which is the slow path a timed-out click still lands on.
    if chat_sessions.claim_card_answer(&env).is_some() {
        return Ok(());
    }

    // ADR-106 D6 level 1: the human replied to one of the round reference rows
    // in this chat, so the Gateway already resolved *which* execution session
    // that round ran in and stamped it on the envelope. Explicit addressing is
    // not a routing question, so it is answered before the router is consulted:
    // no queue hop, no model call, and no later stage may re-decide it. A
    // session bound to another chat is refused downstream rather than re-bound
    // (D11) — an address that cannot be served is never answered with a
    // different one.
    if let Some(session_id) = crate::agent::chat_router::runner::addressed_session(&env)
        && !env.source_chat_session_id.is_empty()
    {
        return route_intent_addressed(session_manager, &session_id, env, work_dir).await;
    }

    // ADR-106 D6 level 3: the human addressed this agent and the chat has exactly
    // one session it may continue, so the follow-up is settled by the bindings
    // (D11) rather than by a model — same no-queue-hop, no-LLM property as level 1.
    //
    // Several candidates are a different case: choosing between them is a
    // decision, so the Runtime asks (a choice card) and delivers nothing. The
    // human's row is already durable, so answering the card is a normal second-level
    // `@` and no turn is lost; zero candidates leave nothing to continue and the
    // ladder falls through to levels 4-5.
    //
    // ADR-106 revision 2026-11-04: a turn that quotes `@session` material takes
    // this whole branch away, exactly like `force_new` — the human attached
    // rounds for the router to READ, and letting the bindings auto-continue
    // (or parking a choice card) would answer a question the message did not
    // ask. The turn lands on the router, which can still create, answer, or
    // propose.
    if crate::agent::chat_router::runner::is_chat_turn(&env)
        && !env.source_chat_session_id.is_empty()
        && crate::agent::chat_router::runner::explicit_mention(&env)
        && !crate::agent::chat_router::runner::force_new(&env)
        && crate::agent::chat_router::runner::pinned_chat_refs(&env).is_empty()
    {
        let chat = env.source_chat_session_id.clone();
        let initiator = Some(env.from.as_str()).filter(|s| !s.is_empty());
        let surface = chat_surface(&env);
        let to = env.from.clone();
        // The card asks about the human's own row, so its thread coordinate is
        // that row — the coordinate the Gateway declared when it wrote it
        // (ADR-106 D3 rev. 2026-11-06). It is never the envelope's
        // `message_id`, which on a group `@` fan-out is a per-target delivery
        // uuid that names no durable row (the 2026-11-06 defect: the card could
        // not be answered, `GET …/answer` returned 422 `origin_gone`, and the
        // send stayed parked forever).
        let message_id = env.chat_row_id.clone();
        let candidates = session_manager
            .lock()
            .await
            .chat_continuations(&chat, initiator, surface);
        match candidates.as_slice() {
            [] => {}
            [only] => {
                return route_intent_addressed(session_manager, &only.session_id, env, work_dir).await;
            }
            many => {
                let asked = {
                    let guard = session_manager.lock().await;
                    guard
                        .emit_session_choice(
                            &chat,
                            &to,
                            &message_id,
                            "session_choice",
                            many.iter().map(|c| c.choice_option()).collect(),
                        )
                        .await
                };
                match asked {
                    Ok(()) => {
                        tracing::debug!(
                            chat_id = %chat,
                            options = many.len(),
                            "chat level-3 choice card written — the message waits on the answer"
                        );
                        return Ok(());
                    }
                    Err(e) => {
                        // A question that could not be asked must not swallow the
                        // message: degrade to the router, which can still answer it.
                        tracing::warn!(
                            chat_id = %chat,
                            error = %e,
                            "session choice card failed — falling through to the router"
                        );
                    }
                }
            }
        }
    }

    // A router turn is an LLM call plus a couple of HTTP hops. Running it here
    // would stop this agent from receiving *anything* — including a `Stop` —
    // for as long as it takes, so it is queued and this loop keeps reading
    // MQTT. The enable switch is checked inline (a few-KB file read, no lock)
    // so a disabled router takes exactly the pre-ADR-099 path instead of
    // paying a queue hop only to be handed back.
    if crate::agent::chat_router::runner::is_chat_turn(&env)
        && crate::agent::chat_router::runner::router_enabled(work_dir)
    {
        let chat_id = env.source_chat_session_id.clone();
        let turn = crate::agent::chat_router::PendingTurn {
            envelope: env,
            designated_session_id: designated_session_id.to_string(),
            node_token: node_token.to_string(),
        };
        if chat_sessions.push_turn(&chat_id, turn) {
            spawn_chat_router_drain(
                Arc::clone(session_manager),
                Arc::clone(chat_sessions),
                chat_id,
                work_dir.to_path_buf(),
            );
        }
        return Ok(());
    }

    // Router off: the deterministic route, unchanged (ADR-099).
    route_intent_legacy(session_manager, designated_session_id, env, false, work_dir).await
}

/// Run one chat's router turns, strictly in arrival order, on a task of its
/// own (ADR-099 §5, design 27 §5.4.4).
///
/// The per-chat claim (`ChatSessionManager::push_turn` / `finish_drain`) is
/// what guarantees exactly one drainer per chat — two turns of one chat must
/// not read the same history anchor and then race on the write-back, while a
/// slow model in one chat may not stall another chat or this agent's inbound
/// loop. When the router does not own a turn (`PassThrough` / `Fallback`) the
/// deterministic route finishes it here, so a router failure costs latency,
/// never the message.
///
/// Each turn runs in a task of its own: a panic inside one turn is observed as
/// an `Err` and the loop still reaches `finish_drain`, so no chat can be left
/// claimed with a queue nobody will drain.
fn spawn_chat_router_drain(
    session_manager: Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    chat_sessions: Arc<crate::agent::chat_router::ChatSessionManager>,
    chat_id: String,
    work_dir: std::path::PathBuf,
) {
    tokio::spawn(async move {
        loop {
            let Some(turn) = chat_sessions.take_turn(&chat_id) else {
                // `false` = nobody is waiting on this chat any more; `true`
                // means a message arrived while we were finishing, so this
                // drainer keeps the claim and takes it next round.
                if chat_sessions.finish_drain(&chat_id) {
                    continue;
                }
                return;
            };
            let sm = Arc::clone(&session_manager);
            let cs = Arc::clone(&chat_sessions);
            let envelope = turn.envelope;
            let designated = turn.designated_session_id;
            let token = turn.node_token.clone();
            let work_dir = work_dir.clone();
            let turn_result = tokio::spawn(async move {
                let outcome =
                    crate::agent::chat_router::runner::handle_intent(&sm, &cs, &envelope, &token)
                        .await;
                finish_chat_turn(&sm, outcome, &designated, envelope, &work_dir)
                    .await
                    .map_err(|e| e.to_string())
            })
            .await;
            match turn_result {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(chat_id = %chat_id, error = %e, "chat router fallback route failed");
                }
                Err(e) => {
                    tracing::error!(chat_id = %chat_id, error = %e, "chat router turn task failed");
                }
            }
        }
    });
}

/// Deliver a queued turn according to what the router decided.
///
/// The router owns a turn it `Handled` — it either answered it or dispatched it.
/// Every other outcome is finished by [`route_intent_legacy`] on this task, so a
/// router that cannot decide costs the chat latency and never the message
/// (ADR-099 §5). A fallback must not re-enter the queue: it is the same
/// envelope, already claimed.
///
/// ADR-106: the degraded route writes no receipt row of its own — the round it
/// eventually opens carries the reference row that tells the human where the
/// message went.
pub(crate) async fn finish_chat_turn(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    outcome: crate::agent::chat_router::runner::Outcome,
    designated_session_id: &str,
    envelope: Box<crate::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::error::Result<()> {
    use crate::agent::chat_router::runner::Outcome;

    match outcome {
        Outcome::Handled => Ok(()),
        Outcome::PassThrough => {
            route_intent_legacy(session_manager, designated_session_id, envelope, false, work_dir)
                .await
        }
        Outcome::Fallback { reason } => {
            tracing::info!(
                reason = %reason,
                "Chat Router fell back to the deterministic route"
            );
            // No background is attached (ADR-107 revision 2026-11-11). The
            // degraded route used to carry a mechanical tail of the chat; in a
            // chat where each message is its own task that tail was five
            // unrelated requests, and a session reads noise as context at least
            // as readily as it reads signal. "Nothing" is honest: the human's
            // words are the whole turn.
            //
            // ADR-099 revision: a chat-sourced human message degraded by the
            // router gets a FRESH execution session, not the mapped one — the
            // mapping is not a semantic verdict and continuing an unrelated old
            // task on a guess is worse than starting a new one. PM tasks and
            // agent-agent intents keep the deterministic reuse (their
            // conversation_id / msg key IS the task identity).
            route_intent_legacy(session_manager, designated_session_id, envelope, true, work_dir)
                .await
        }
    }
}

/// The deterministic route that existed before ADR-099: registry key →
/// execution session → `SessionMessage::Intent`.
///
/// Also the degraded path of a Chat turn the router could not decide, which is
/// why the router's own result is not consulted here — a fallback must never
/// re-enter the queue.
///
/// `fresh` (set only by the router's `Fallback` outcome) routes a Chat-sourced
/// human message to a **newly created** execution session instead of the
/// mapped one (ADR-099 revision): a degraded router has no semantic verdict,
/// and the registry mapping is not one either — continuing an unrelated old
/// task on a guess is worse than starting clean. `PassThrough` (router off,
/// PM, agent-agent, responses) keeps the deterministic reuse unchanged.
async fn route_intent_legacy(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: Box<crate::agent::inbound::IntentEnvelope>,
    fresh: bool,
    work_dir: &std::path::Path,
) -> crate::error::Result<()> {
    let target = resolve_legacy_route(session_manager, designated_session_id, &env, fresh).await?;
    deliver_intent_turn(session_manager, target, env, work_dir).await
}

/// ADR-106 D6 level 1: deliver an explicitly addressed turn into that session.
///
/// The chat's reference row named the execution session and the Gateway read
/// the address off it, so this path decides nothing about *which* session runs
/// the work — it only checks that the session still exists (reopening a closed
/// one) and that it belongs to this chat. `chat_dispatch` owns both checks and
/// the D11 refusal, so the address is validated by exactly the same code the
/// router's own `dispatch(existing)` runs through; the two paths must not grow
/// two different notions of a valid address.
async fn route_intent_addressed(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    session_id: &str,
    env: Box<crate::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::error::Result<()> {
    let chat_session_id = env.source_chat_session_id.clone();
    let initiator = env.from.clone();
    // Guard released before the delivery: `send_to_session` takes the same
    // lock, and a tokio Mutex is not reentrant.
    let target = {
        let mut guard = session_manager.lock().await;
        guard
            .chat_dispatch(
                &chat_session_id,
                crate::agent::chat_router::tool::Target::Existing(session_id.to_string()),
                crate::agent::session::intent_routing::SessionSeed::from_json(
                    &env.session_config_json,
                ),
                Some(initiator.as_str()),
            )
            .await?
    };
    deliver_intent_turn(session_manager, target, env, work_dir).await
}

/// Which execution session the deterministic route delivers into, and whether
/// this call created it (`opened_new`, ADR-106 D3).
async fn resolve_legacy_route(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: &crate::agent::inbound::IntentEnvelope,
    fresh: bool,
) -> crate::error::Result<(String, bool)> {
    use crate::agent::session::intent_routing::routing_key;

    let origin = acowork_core::intent::TurnOrigin::parse(&env.kind);
    // Candidate session: the designated one for responses, registry otherwise.
    if origin == acowork_core::intent::TurnOrigin::AgentResponse
        && !designated_session_id.is_empty()
    {
        let guard = session_manager.lock().await;
        if guard.get_session(designated_session_id).is_some() {
            return Ok((designated_session_id.to_string(), false));
        }
    }
    // The initiator's session-config suggestion (§4) is consumed on whichever
    // branch the routing takes: at creation here, or applied to the session the
    // message was routed into (ADR-099).
    let seed = crate::agent::session::intent_routing::SessionSeed::from_json(
        &env.session_config_json,
    );
    let is_chat_human =
        origin.policy().router_eligible && !env.source_chat_session_id.is_empty();
    if is_chat_human {
        // ADR-106 D6/D11: a Chat turn never consults the intent-context
        // registry. Its whole address space is the sessions bound to this chat,
        // and it continues one only when there is exactly one to choose from.
        // The retired `chat:{csid}:{initiator}` mapping used to answer "whatever
        // this chat last ran", which is a guess about intent dressed up as a
        // fact about address; several candidates now means a new session of this
        // turn's own — the same call the router's `dispatch(new)` makes.
        let mut guard = session_manager.lock().await;
        // `fresh` is the degraded-router case: the router read the conversation
        // and failed to decide, so nothing here may continue old work.
        //
        // `force_new` is ADR-106 D6's cheap escape, and it belongs to the whole
        // ladder rather than to the router's level 3: when the human answered
        // the addressing card with "new task", a chat with exactly one bound
        // session still may not continue it — that is the same rule that makes
        // the router offer no candidates, applied to the deterministic route
        // (this is the path a Chat turn takes with the router switched off).
        let continuation = if fresh || crate::agent::chat_router::runner::force_new(env) {
            None
        } else {
            guard.chat_continuation(
                &env.source_chat_session_id,
                Some(env.from.as_str()).filter(|s| !s.is_empty()),
                chat_surface(env),
            )
        };
        let target = match continuation {
            Some(session_id) => crate::agent::chat_router::tool::Target::Existing(session_id),
            None => crate::agent::chat_router::tool::Target::New,
        };
        guard
            .chat_dispatch(
                &env.source_chat_session_id,
                target,
                seed,
                Some(env.from.as_str()),
            )
            .await
    } else {
        session_manager
            .lock()
            .await
            .route_intent_session(
                &routing_key(&env.conversation_id, &env.message_id),
                seed,
                // ADR-099: a PM task dispatched from a group chat binds
                // that session to the group, so follow-ups there can find
                // it. Empty for agent-to-agent and cron intents.
                Some(env.source_chat_session_id.as_str()),
                // ADR-076 §决策 4: the session's initiator is the
                // envelope's `from` — the human who sent the message,
                // or the agent instance that started the work. Never
                // the account this Runtime happens to be carrying.
                Some(env.from.as_str()),
                // ADR-076 §决策 4 (rev.): the read-only awareness list the
                // Gateway seeded (both agents' owner + guests + the
                // originator). This is the agent-to-agent branch — the
                // initiator is an agent, so without this no human could
                // read the session. Stamped only when it creates one.
                &env.aware_users,
            )
            .await
    }
}

/// Which Chat surface an envelope came from. The Gateway stamps the kind on the
/// delivery (ADR-099) — the Runtime must not infer it — and the deterministic
/// route needs it because the candidate filter differs per surface: a group only
/// ever offers the speaker's own sessions.
fn chat_surface(
    env: &crate::agent::inbound::IntentEnvelope,
) -> crate::agent::session::chat_candidates::CandidateSurface {
    use crate::agent::session::chat_candidates::CandidateSurface;

    let kind = env
        .params
        .get("chat_kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if crate::agent::chat_router::prompt::is_group_surface(kind) {
        CandidateSurface::Group
    } else {
        CandidateSurface::Direct
    }
}

/// The reference parts one delivery carries: whatever the sender already
/// stamped into `params.context_refs` (ADR-107 — today the degraded route's
/// background), plus this turn's pinned `@session` material rendered to
/// `referenced_round` parts (ADR-106 revision 2026-11-04).
///
/// The material travels on EVERY delivery path a reference-carrying turn
/// takes — the addressed continuation (levels 1–2, card answers' re-delivery
/// included) and the degraded route alike. One renderer with the router's
/// Block C (`render_pinned_rounds`): the same bodies, the same per-field
/// clamps and the same total budget, so what the router was shown and what
/// this session receives cannot drift.
fn context_refs_with_material(
    params: &serde_json::Value,
    work_dir: &std::path::Path,
) -> Vec<acowork_core::MessageRef> {
    let mut context_refs = crate::agent::intent_turn::context_refs_from_params(params);
    let pinned = crate::agent::chat_router::runner::pinned_chat_refs_from_params(params);
    if !pinned.is_empty() {
        context_refs.extend(
            crate::agent::chat_router::runner::render_pinned_rounds(
                &work_dir.join("conversations"),
                &pinned,
            )
            .into_iter()
            .map(|body| acowork_core::MessageRef::referenced_round(body.trim().to_string()))
            .filter(|part| !part.is_empty()),
        );
    }
    context_refs
}

/// Hand one intent to the session the routing stage chose.
///
/// Split out of [`route_intent_legacy`] so the addressed path (D6 level 1) and
/// the registry path (levels 4–5) share one delivery — and therefore one
/// pending-queue record, one [`TurnSurface`], and one `opened_new` stamp.
async fn deliver_intent_turn(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    target: (String, bool),
    env: Box<crate::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::error::Result<()> {
    use crate::agent::inbound::IntentEnvelope;
    use crate::agent::intent_turn::render_intent_message;
    use crate::agent::session::RoutedIntent;
    use crate::agent::session::SessionMessage;

    let IntentEnvelope {
        from,
        action,
        params,
        message_id,
        conversation_id,
        source_chat_session_id,
        repo,
        session_config_json: _,
        kind,
        in_reply_to,
        status,
        has_human,
        chat_attachment_ids,
        chat_row_id,
        // Consumed at creation in `resolve_legacy_route`, not here — the
        // session this turn runs in is already routed and stamped.
        aware_users: _,
        interrupt,
    } = *env;

    // A PM dispatch's wake-up playbook is model-facing and ephemeral: it
    // bypasses the rendered message and history entirely, injected into
    // the turn's system block (see `ContextBuilder::set_task_brief`).
    // Origin-gated: a peer's params are never trusted with the system
    // block (`extract_assignment_brief`).
    let assignment_brief = crate::agent::intent_turn::extract_assignment_brief(&kind, &params);
    // ADR-106 D13: the PM task a delivery's conversation names is the block's
    // task chip. Read off the Gateway's routing key, not off `params` — a peer
    // must not be able to label a Chat block with a task it does not own.
    let task_id = acowork_core::intent::task_id_from_conversation(&conversation_id)
        .unwrap_or_default();
    // ADR-107: reference parts the sender attached to this turn (today the
    // router's degraded-route background). Read off `params` for the same
    // reason the attachments are: one opaque object, no wire change for data
    // only the Runtime produces and only the Runtime reads.
    let context_refs = context_refs_with_material(&params, work_dir);
    let content = render_intent_message(
        &from,
        &action,
        &params,
        &message_id,
        &conversation_id,
        &source_chat_session_id,
        &repo,
        &kind,
        &in_reply_to,
        &status,
    );
    // The same envelope, for the other audience: `content` above is the prompt
    // (coordinates in it, `params` as compact JSON), this is what a human reads.
    // Produced here, at the one boundary that holds the envelope, so the surfaces
    // never have to interpret the machine format.
    let display = crate::agent::intent_turn::render_intent_display(&kind, &action, &params);

    // Delivery: whose turn is this, and what does a busy session do with it?
    // Two facts, resolved in one place: what the SENDER declared on the envelope
    // (`interrupt`, the same choice the execution composer's HTTP send makes) and
    // what this ORIGIN is allowed to do (`TurnPolicy::supersede`, the ceiling).
    //
    // A person's own Chat turn therefore takes effect NOW by default (ADR-044
    // §4.5): the run that was going when they typed is superseded and no queue row
    // is written — a turn that starts immediately was never waiting. This is the
    // arm the waiting-queue defect was about: a reply typed into a running block
    // landed in the pending list even though the same words in the execution
    // composer aborted the turn. `interrupt: false` is the sender's explicit
    // "let it finish, queue this"; a peer's `intent_send` claiming `true` is
    // clamped down, because a third party must never be the reason a run the
    // human is watching stops. ADR-106 retired the routing reaction row the
    // queue pointer used to feed: the chat coordinate and the participant who can
    // answer are carried on the turn's surface, and the round's reference row is
    // what tells the chat where the message went.
    let origin = acowork_core::intent::TurnOrigin::parse(&kind);
    let delivery = RoutedIntent::resolve(
        origin,
        interrupt,
        !source_chat_session_id.is_empty()
            && crate::agent::intent_turn::turn_kind_semantics(&kind, &message_id).1,
        || crate::agent::session_state::PendingIntent {
            message_id: message_id.clone(),
            from: from.clone(),
            preview: crate::agent::session_state::pending_preview(
                &crate::agent::session_state::preview_source(
                    params.get("message").and_then(|v| v.as_str()).unwrap_or(""),
                    &context_refs,
                    // The queue is a human surface: it names the waiting
                    // turn the way the round it opens will.
                    display.as_ref(),
                ),
            ),
            from_chat: true,
        },
    );
    let opened_new = target.1;
    // ADR-100 follow-up: this turn's Chat obligations, produced from the same
    // envelope fields the route already read. One producer for every
    // transport: the loop's card writer, the human-awaiting gate and the
    // reference-row writer all read this value instead of re-deriving it.
    let surface = crate::agent::intent_turn::TurnSurface::new(
        source_chat_session_id,
        &message_id,
        &from,
        has_human,
    );
    session_manager.lock().await.send_routed_intent(
        &target.0,
        SessionMessage::Intent {
            content,
            message_id,
            surface,
            from,
            action,
            repo,
            kind,
            chat_attachment_ids,
            // A human Chat turn may carry workspace references without a pin
            // (the Chat surface's composer never pins).
            attached_items: crate::agent::intent_turn::attached_items_from_params(&params)
                .unwrap_or_default(),
            // ADR-122 §4.3 D13: metadata only — the bytes are pulled by the
            // session task that runs the turn, never here (see the field's doc).
            transfer_attachments: crate::agent::intent_turn::transfer_attachments_from_params(
                &params,
            ),
            in_reply_to,
            // ADR-106 D3: the Chat row this delivery opens or answers, as the
            // Gateway declared it. Empty = an origin turn.
            chat_row_id,
            assignment_brief,
            task_id,
            // ADR-106 D3: the deterministic route knows whether it created the
            // session it is delivering into; only the turn's reference row can
            // state that to the chat, and only the transport knows it.
            opened_new: Some(opened_new),
            // ADR-107: context the sender supplied that the human did not type.
            context_refs,
            display,
        },
        delivery,
    )
}

/// Which lifecycle state to report in a `SessionNotOpened` payload.
///
/// ADR-038: `Closed` (on disk, not in memory) and `NotFound` (no session at
/// all) get different toasts in the Desktop, so the two must not collapse into
/// one string. Callers only ask after they failed to find an in-memory task.
fn not_opened_reason(
    manager: &crate::agent::session::SessionManager,
    session_id: &str,
    work_dir: &std::path::Path,
) -> &'static str {
    match manager.get_lifecycle_state(session_id, work_dir) {
        crate::agent::session::SessionLifecycleState::Closed => "session_closed",
        _ => "session_not_found",
    }
}

/// Publish `SessionNotOpened` for a session-scoped message that found no task,
/// so the client can offer a reopen affordance instead of leaving the human's
/// words in a bubble that never becomes a turn.
///
/// Best-effort and detached: the callers run inline on the single inbound
/// dispatch loop, so nobody may wait on the broker, and a failed publish must
/// not change the error the caller already has.
fn spawn_session_not_opened(
    lifecycle_publisher: &crate::mqtt::MqttChunkPublisher,
    session_id: &str,
    attempted_command: &str,
    reason: &str,
) {
    let publisher = lifecycle_publisher.clone();
    let sid = session_id.to_string();
    let cmd = attempted_command.to_string();
    let reason = reason.to_string();
    tokio::spawn(async move {
        let _ = publisher
            .publish_session_not_opened(&sid, &cmd, &reason)
            .await;
    });
}

/// Forward an `InboundMessage` to the session task's `agent_inbound_tx`.
///
/// ADR-038: when the target session is not Active (Closed or NotFound
/// in `SessionManager`), we return an error AND publish a structured
/// `SessionNotOpened` event so the Desktop can surface a reopen
/// affordance. Without this, a frontend that forgot to send
/// `open_session` first would silently drop the message — the bug we
/// are fixing here.
async fn forward_to_session_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
    lifecycle_publisher: &crate::mqtt::MqttChunkPublisher,
    session_id: &str,
    attempted_command: &str,
    work_dir: &std::path::Path,
    msg: crate::agent::inbound::InboundMessage,
) -> crate::error::Result<()> {
    use crate::error::RuntimeError;
    // Hold the SessionManager lock for the whole body: `SessionHandle`
    // is borrowed from the manager (no Clone impl), and `send_inbound`
    // only does `touch()` + `try_send()` — neither touches the manager,
    // so keeping the lock here is safe and avoids a re-borrow.
    let manager_guard = session_manager.lock().await;
    let handle = match manager_guard.get_session(session_id) {
        Some(h) => h,
        None => {
            // Determine reason: Closed (file exists on disk) vs NotFound
            // (no file) — the Desktop uses this to render the right toast.
            let reason = not_opened_reason(&manager_guard, session_id, work_dir);
            tracing::warn!(
                session_id = %session_id,
                attempted_command = %attempted_command,
                reason = %reason,
                "session not Active: forwarding SessionNotOpened",
            );
            // Best-effort publish — never block on the broker.
            spawn_session_not_opened(lifecycle_publisher, session_id, attempted_command, reason);
            return Err(RuntimeError::Config(format!(
                "session not Active ({}): {}",
                reason, session_id,
            )));
        }
    };
    handle
        .send_inbound(msg)
        .map_err(|e| RuntimeError::Config(format!("send_inbound failed: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::inbound::InboundMessage;
    use crate::mqtt::control_handler::ControlAction;

    /// ADR-076 §决策 4: after the second wave of the HTTP migration the MQTT
    /// control plane holds exactly one variant — `Intent` — and it is
    /// not a user action. A session-scoped command cannot be expressed
    /// at all — there is no `ControlAction` variant and no proto field
    /// for it — so "refused over MQTT" is enforced by the compiler
    /// rather than by an assert.
    ///
    /// What this test pins is the *routing* of the survivor: `Intent`
    /// maps to a system-level (`""`) `IntentMessage`.
    #[test]
    fn only_non_user_signals_map_over_mqtt() {
        let (route, msg) = control_action_to_inbound(ControlAction::IntentReceived {
            from: "cron:agent".into(),
            action: "hourly_check".into(),
            params_json: r#"{"k":1}"#.into(),
            message_id: "m-1".into(),
            conversation_id: String::new(),
            source_agent_session_id: String::new(),
            source_chat_session_id: String::new(),
            repo: String::new(),
            session_config_json: String::new(),
            kind: String::new(),
            in_reply_to: String::new(),
            status: String::new(),
            has_human: None,
            chat_attachment_ids: Vec::new(),
            chat_row_id: String::new(),
            aware_users: Vec::new(),
            interrupt: None,
        })
        .expect("Intent must map");
        assert_eq!(
            route, "",
            "cron intent has no target session — system-level"
        );

        match msg {
            InboundMessage::IntentMessage(env) => {
                assert_eq!(env.from, "cron:agent");
                assert_eq!(env.action, "hourly_check");
                assert_eq!(env.params["k"], 1);
                assert_eq!(env.message_id, "m-1");
            }
            other => panic!("expected IntentMessage, got {other:?}"),
        }
    }

    /// Malformed `params_json` must not panic — it degrades to `{}`.
    #[test]
    fn intent_with_bad_params_json_degrades_to_empty_object() {
        let (_, msg) = control_action_to_inbound(ControlAction::IntentReceived {
            from: "cron:x".into(),
            action: "a".into(),
            params_json: "not json".into(),
            message_id: String::new(),
            conversation_id: String::new(),
            source_agent_session_id: String::new(),
            source_chat_session_id: String::new(),
            repo: String::new(),
            session_config_json: String::new(),
            kind: String::new(),
            in_reply_to: String::new(),
            status: String::new(),
            has_human: None,
            chat_attachment_ids: Vec::new(),
            chat_row_id: String::new(),
            aware_users: Vec::new(),
            interrupt: None,
        })
        .expect("Intent must still map");

        match msg {
            InboundMessage::IntentMessage(env) => assert!(env.params.is_object()),
            other => panic!("expected IntentMessage, got {other:?}"),
        }
    }

    // ── ADR-099 §5: where a Chat turn runs ─────────────────────────

    use crate::agent::chat_router::ChatSessionManager;
    use crate::agent::inbound::IntentEnvelope;

    /// A human Chat message — the one Intent shape the Chat Router takes.
    fn chat_envelope(chat_id: &str, text: &str) -> Box<IntentEnvelope> {
        Box::new(IntentEnvelope {
            from: "user:u-1".into(),
            action: "user_message".into(),
            params: serde_json::json!({ "message": text, "chat_kind": "dm" }),
            message_id: "m-1".into(),
            conversation_id: String::new(),
            source_chat_session_id: chat_id.into(),
            repo: String::new(),
            session_config_json: String::new(),
            kind: "user_message".into(),
            in_reply_to: String::new(),
            status: String::new(),
            has_human: Some(true),
            chat_attachment_ids: Vec::new(),
            chat_row_id: "m-1".into(),
            aware_users: Vec::new(),
            interrupt: None,
        })
    }

    fn chat_user_message(chat_id: &str, text: &str) -> InboundMessage {
        InboundMessage::IntentMessage(chat_envelope(chat_id, text))
    }

    /// A `SessionManager` + `ChatSessionManager` pair over `work_dir`, with the
    /// Gateway host pointed at a non-routable address.
    ///
    /// That last part is not cosmetic: these tests exercise the hand-off, not a
    /// full router turn, and a stray `await` must never let a drain task talk to
    /// the Gateway that happens to be running on the developer's machine.
    fn chat_router_test_pair(
        work_dir: &std::path::Path,
    ) -> (
        Arc<tokio::sync::Mutex<crate::agent::session::SessionManager>>,
        Arc<ChatSessionManager>,
    ) {
        use crate::agent::agent_core::AgentCore;
        use crate::agent::session::SessionManager;
        use crate::tools::workspace_resolver::WorkspaceResolver;

        let config = crate::config::RuntimeConfig {
            work_dir: work_dir.to_string_lossy().to_string(),
            gateway_host: Some("240.0.0.1".into()),
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.chat_router_route"
            version = "1.0.0"
            name = "Test chat router route"
            description = "Pin where a Chat turn is executed"
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "mock"
            model = "test-model"
            "#,
        )
        .unwrap();
        let provider = Arc::new(acowork_core::providers::mock::MockProvider::single_text(
            "test",
        ));
        let core = Arc::new(AgentCore::new(
            config,
            manifest,
            provider,
            Vec::<crate::agent::agent_core::BuiltinToolEntry>::new(),
        ));
        let mut manager = SessionManager::new(core, Default::default());
        manager.set_resolver(Arc::new(std::sync::RwLock::new(
            WorkspaceResolver::new_for_test(vec![]),
        )));
        (
            Arc::new(tokio::sync::Mutex::new(manager)),
            Default::default(),
        )
    }

    /// The head-of-line fix (ADR-099 §5): a Chat message is queued for a
    /// per-chat drain task and the inbound loop returns immediately — it must
    /// not run an LLM call plus two HTTP hops on the task that reads MQTT, or
    /// the agent would stop receiving everything, `Stop` included.
    ///
    /// The queueing path has no await point, so on this current-thread runtime
    /// the spawned drain is never polled; the runtime teardown drops it. That
    /// is exactly what lets the test observe the hand-off itself.
    #[tokio::test]
    async fn a_chat_turn_is_queued_instead_of_running_on_the_inbound_loop() {
        let dir = tempfile::TempDir::new().expect("temp work dir");
        let (sm, chat_sessions) = chat_router_test_pair(dir.path());

        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            chat_user_message("cs-queue", "hello"),
            dir.path(),
            "node-token",
        )
        .await
        .expect("queueing a chat turn cannot fail");

        assert!(
            chat_sessions.chat_is_busy("cs-queue"),
            "the chat must hold a drain claim"
        );
        assert_eq!(
            chat_sessions.pending_turns("cs-queue"),
            1,
            "the message waits in the queue, it is never dropped"
        );
        assert!(
            sm.try_lock()
                .expect("the inbound loop must not hold the manager")
                .active_sessions()
                .is_empty(),
            "nothing may be routed inline while the router is on"
        );
    }

    /// A click on a live card is the parked turn's tool result, not a new
    /// routing question: it is claimed before every ladder level and the
    /// envelope is consumed. Level 1 would otherwise serve the "continue"
    /// click as an ordinary addressed turn — delivering the message a second
    /// time while the parked turn waits out its timeout beside it.
    #[tokio::test]
    async fn a_click_on_a_live_card_is_claimed_before_the_ladder() {
        let dir = tempfile::TempDir::new().expect("temp work dir");
        let (sm, chat_sessions) = chat_router_test_pair(dir.path());
        let (tx, rx) = tokio::sync::oneshot::channel();
        chat_sessions.register_card("cs-click", "m-1", tx);

        let mut click = chat_envelope("cs-click", "go on");
        click.params.as_object_mut().unwrap().insert(
            acowork_core::protocol::TARGET_SESSION_PARAM.to_string(),
            serde_json::json!("sess-old"),
        );
        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            InboundMessage::IntentMessage(click),
            dir.path(),
            "node-token",
        )
        .await
        .expect("a claimed click cannot fail");

        // The parked turn holds the answer...
        let answer = rx.await.expect("the click wakes the parked turn");
        assert_eq!(
            answer,
            crate::agent::chat_router::RouteAnswer::Continue {
                session_id: "sess-old".into()
            }
        );
        // ...and the envelope never reached the ladder: nothing queued,
        // nothing routed inline.
        assert_eq!(chat_sessions.pending_turns("cs-click"), 0);
        assert!(
            sm.try_lock()
                .expect("the inbound loop must not hold the manager")
                .active_sessions()
                .is_empty(),
            "a claimed click must not be delivered by level 1 as well"
        );
    }

    /// The same click with no live card is an ordinary addressed turn: the
    /// claim reads nothing and level 1 serves it exactly as before this tool
    /// existed — the slow path a timed-out card falls back to.
    #[tokio::test]
    async fn a_click_with_no_live_card_takes_the_ladder() {
        let dir = tempfile::TempDir::new().expect("temp work dir");
        let (sm, chat_sessions) = chat_router_test_pair(dir.path());

        let mut click = chat_envelope("cs-stale", "go on");
        click.params.as_object_mut().unwrap().insert(
            acowork_core::protocol::TARGET_SESSION_PARAM.to_string(),
            serde_json::json!("sess-old"),
        );
        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            InboundMessage::IntentMessage(click),
            dir.path(),
            "node-token",
        )
        .await
        .expect("an addressed turn routes inline");

        // Level 1 ran: the queue stayed empty (the router was never asked).
        assert_eq!(chat_sessions.pending_turns("cs-stale"), 0);
        assert!(!chat_sessions.chat_is_busy("cs-stale"));
    }

    /// ADR-099 D8 kill switch: with `chat_router.enabled = false` a Chat message
    /// takes the pre-ADR-099 path — inline, deterministic, never queued — so
    /// switching the feature off cannot turn into a message-loss mode, and the
    /// suites that assert on immediate routing keep working.
    #[tokio::test]
    async fn a_disabled_router_routes_a_chat_message_inline() {
        let dir = tempfile::TempDir::new().expect("temp work dir");
        std::fs::create_dir_all(dir.path().join("config")).expect("config dir");
        std::fs::write(
            dir.path().join("config").join("agent_config.json"),
            r#"{"chat_router":{"enabled":false}}"#,
        )
        .expect("write agent_config");
        let (sm, chat_sessions) = chat_router_test_pair(dir.path());

        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            chat_user_message("cs-off", "hello"),
            dir.path(),
            "node-token",
        )
        .await
        .expect("the deterministic route must deliver inline");

        assert!(
            !chat_sessions.chat_is_busy("cs-off"),
            "a disabled router must not pay the queue hop"
        );
        assert_eq!(
            sm.try_lock()
                .expect("lock is free once routed")
                .active_sessions()
                .len(),
            1,
            "the message reached an execution session"
        );
    }

    /// ADR-106 revision 2026-11-04: a turn that quotes `@session` material
    /// takes the whole level-3 branch away — the bindings deliver nothing and
    /// no choice card is parked; the message waits on the router instead (a
    /// quoted round is material to read, not a continuation to decide).
    /// Control: the same `@` without material keeps the deterministic
    /// continuation — the suppression must not widen into disabling level 3.
    #[tokio::test]
    async fn quoted_material_takes_the_level_three_branch_away() {
        use crate::agent::chat_router::tool::Target;
        let dir = tempfile::TempDir::new().expect("temp work dir");
        let (sm, chat_sessions) = chat_router_test_pair(dir.path());
        // Exactly one continuation candidate: a session bound to this chat and
        // this speaker, so level 3 would auto-deliver if it ran.
        let bound = {
            let mut guard = sm.lock().await;
            guard
                .chat_dispatch("cs-refs", Target::New, None, Some("user:u-1"))
                .await
                .expect("bind a session to the chat")
                .0
        };

        let mut env = chat_envelope("cs-refs", "把引用的轮次汇总一下");
        env.params[acowork_core::protocol::EXPLICIT_MENTION_PARAM] = serde_json::json!(true);
        env.params[acowork_core::protocol::CHAT_REFS_PARAM] = serde_json::json!([{
            "agent_instance_id": "i-1",
            "session_id": bound,
            "round_id": "r:m-2",
            "terminal": true,
        }]);
        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            InboundMessage::IntentMessage(env),
            dir.path(),
            "node-token",
        )
        .await
        .expect("queueing a referenced turn must not fail");
        assert_eq!(
            chat_sessions.pending_turns("cs-refs"),
            1,
            "refs skip level 3 — the turn lands on the router queue, delivered by nobody"
        );
        assert_eq!(
            sm.try_lock().expect("free").active_sessions().len(),
            1,
            "no second session was opened for a suppressed continuation"
        );

        // Control: the same @ with no material still auto-continues — level 3
        // delivers directly, so the turn never joins the router queue. The
        // referenced turn above is still parked there, so the observable is
        // that the queue does not grow, not that it drains.
        let pending_before = chat_sessions.pending_turns("cs-refs");
        let mut plain = chat_envelope("cs-refs", "继续");
        plain.params[acowork_core::protocol::EXPLICIT_MENTION_PARAM] = serde_json::json!(true);
        route_intent_inbound(
            &sm,
            &chat_sessions,
            "",
            InboundMessage::IntentMessage(plain),
            dir.path(),
            "node-token",
        )
        .await
        .expect("an unreferenced @ must keep the deterministic route");
        assert_eq!(
            chat_sessions.pending_turns("cs-refs"),
            pending_before,
            "without refs level 3 still fires — the router is never paid for a settled address"
        );
        assert_eq!(
            sm.try_lock().expect("free").active_sessions().len(),
            1,
            "the continuation reused the bound session"
        );
    }

    /// ADR-106 revision 2026-11-04 + ADR-107: the delivery path's reference
    /// parts are the sender's own refs first, then one `referenced_round` per
    /// pinned quadruple, rendered from disk with the router's own renderer.
    #[test]
    fn delivery_attaches_pinned_material_after_the_senders_own_refs() {
        let dir = tempfile::TempDir::new().expect("temp work dir");
        let conv = dir.path().join("conversations");
        std::fs::create_dir_all(&conv).expect("conversations dir");
        // One recorded round on disk, exactly as the runtime writer leaves it:
        // a transcript whose rows carry their round stamp, plus the side table.
        let entry = |role: &str, content: &str| crate::conversation::ConversationEntry {
            id: format!("{role}-{content}"),
            ts: "2026-11-04T00:00:00.000Z".to_string(),
            role: role.to_string(),
            content: content.to_string(),
            metadata: Some(serde_json::json!({
                crate::rounds::META_KEY_ROUND_ID: "r:m-2"
            })),
            kind: None,
        };
        let lines: Vec<String> = [
            entry("user", "the pinned ask"),
            entry("assistant", "the pinned answer"),
        ]
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
        std::fs::write(conv.join("sess-a.jsonl"), lines.join("\n") + "\n").unwrap();
        crate::rounds::append_record(
            &crate::rounds::rounds_path(&conv, "sess-a"),
            &crate::rounds::RoundRecord {
                round_id: "r:m-2".into(),
                user: Some(0),
                answer: Some(1),
                card: None,
                terminal: true,
                status: Some("completed".into()),
                ts: "2026-11-04T00:00:01.000Z".into(),
            },
        )
        .unwrap();

        let params = serde_json::json!({
            "message": "汇总一下",
            // The degraded route's background is already stamped in params —
            // the material must append to it, never replace it.
            "context_refs": [{"kind": "chat_background", "content": "the chat tail"}],
            acowork_core::protocol::CHAT_REFS_PARAM: [{
                "agent_instance_id": "i-1",
                "session_id": "sess-a",
                "round_id": "r:m-2",
                "terminal": true,
            }],
        });
        let refs = context_refs_with_material(&params, dir.path());
        assert_eq!(refs.len(), 2, "{refs:?}");
        assert_eq!(refs[0], acowork_core::MessageRef::chat_background("the chat tail"));
        assert_eq!(refs[1].kind, acowork_core::REF_KIND_REFERENCED_ROUND);
        assert!(refs[1].content.starts_with("session sess-a · round r:m-2 · completed"), "{refs:?}");
        assert!(refs[1].content.contains("the pinned ask"), "{refs:?}");

        // No refs on the turn: the function is exactly the old reader.
        let plain = serde_json::json!({"message": "hi"});
        assert!(context_refs_with_material(&plain, dir.path()).is_empty());
    }

    /// ADR-099 §5: the router's failure mode is latency, never message loss.
    /// A turn the router declined or could not decide is finished by the
    /// deterministic route on the drain task; a turn it `Handled` is left alone
    /// — delivering it again would run the user's message twice.
    #[tokio::test]
    async fn a_degraded_router_turn_is_still_delivered() {
        use crate::agent::chat_router::runner::Outcome;

        let dir = tempfile::TempDir::new().expect("temp work dir");
        let (sm, _) = chat_router_test_pair(dir.path());
        let sessions = || sm.try_lock().expect("lock free").active_sessions().len();

        finish_chat_turn(
            &sm,
            Outcome::Handled,
            "",
            chat_envelope("cs-handled", "hello"),
            dir.path(),
        )
        .await
        .expect("a handled turn is already complete");
        assert_eq!(
            sessions(),
            0,
            "the drainer must not re-deliver a handled turn"
        );

        for outcome in [
            Outcome::PassThrough,
            Outcome::Fallback {
                reason: "stub: model unavailable".to_string(),
            },
        ] {
            let chat = match &outcome {
                Outcome::PassThrough => "cs-passthrough",
                _ => "cs-fallback",
            };
            finish_chat_turn(&sm, outcome, "", chat_envelope(chat, "hello"), dir.path())
                .await
                .expect("the deterministic route must deliver a declined turn");
        }
        assert_eq!(
            sessions(),
            2,
            "a degraded router turn costs latency, never the message"
        );
    }
}
