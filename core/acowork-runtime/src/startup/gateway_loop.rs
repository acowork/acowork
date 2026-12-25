//! Phase D: announce ready and enter the main Gateway loop.
//!
//! ADR-033: MQTT-only mode (gRPC removed per ADR-034 §8 Phase 2).
//! ADR-034 §8 Phase 2-1: single dispatch table for InboundMessage.
//! ADR-034 §8 Phase 2-2: gRPC path removed.

use crate::adapter::cli::LogReloadHandle;
use crate::middleware::domain::tools::mcp::mcp_retry::RetryTick;
use crate::model::config::RuntimeConfig;
use crate::model::error::Result;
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
                match crate::adapter::mqtt::control_handler::parse_control_payload(&topic, &payload) {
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
        return Err(crate::model::error::RuntimeError::Config(
            "Phase D entered without MQTT client (gRPC path removed per ADR-034 §8 Phase 2)".into(),
        ));
    }

    tracing::info!("All subsystems ready, announcing via MQTT");
    // Lifecycle publisher: used by dispatch_inbound to push SessionCreated /
    // SessionDeleted events to the MQTT broker so the Desktop (and any other
    // subscriber) can update its session list without polling. Cloned cheaply.
    let lifecycle_publisher: crate::adapter::mqtt::MqttChunkPublisher =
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
            crate::adapter::mqtt::MqttChunkPublisher::from_runtime_client(mqtt)
        } else {
            // Unreachable: checked above.
            return Err(crate::model::error::RuntimeError::Config(
                "lifecycle publisher: MQTT client disappeared".into(),
            ));
        };

    // Companion to `lifecycle_publisher`: re-publishes the retained
    // `acowork/agents/{id}/config` snapshot. The MCP-reconnect
    // branch in `mqtt_only_loop` calls this after
    // `connect_mcp_with_reconcile_and_filter` finishes so the
    // Desktop Tools panel refreshes the per-tool list / chevron
    // count without a tab remount (the previous workaround).
    let config_publisher: crate::adapter::mqtt::MqttAgentConfigPublisher =
        if let Some(ref mqtt) = ctx.mqtt_client {
            crate::adapter::mqtt::MqttAgentConfigPublisher::from_runtime_client(mqtt)
        } else {
            // Unreachable: same guard as `lifecycle_publisher` above.
            return Err(crate::model::error::RuntimeError::Config(
                "config publisher: MQTT client disappeared".into(),
            ));
        };

    // ADR-099: per-chat router state (one slot per Chat session). Lives as
    // long as the Runtime process: dropping it would only cost one rebuilt
    // history window per chat, but the per-chat serialization is what keeps
    // two turns of one chat from racing on the same anchor.
    let chat_sessions = Arc::new(crate::middleware::domain::agent::chat_router::ChatSessionManager::new());

    // ADR-135 §9: the chat agent's host, when the subagent plane is on. The
    // boot context holds the manager itself; the dispatch path reads it through
    // the same slot type the HTTP surface uses, so both see one arc.
    let chat_host: crate::adapter::http::server::SharedSubagentHostSlot =
        Arc::new(tokio::sync::RwLock::new(ctx.subagent_host.clone()));

    // The Runtime's half of the acceptance protocol: every inbound Intent it
    // routes is answered back to the Gateway that published it, so a message
    // this process cannot route stops looking delivered (see
    // `agent::intent_accept`).
    let acceptance_reporter = crate::middleware::domain::agent::intent_accept::AcceptanceReporter::new(
        config.agent_instance_id.clone(),
        config.gateway_host.as_deref().unwrap_or("127.0.0.1"),
        config.gateway_http_base.as_deref(),
        config.mqtt_password.clone().unwrap_or_default(),
    );

    let result = mqtt_only_loop(LoopDeps {
        session_manager: &session_manager,
        chat_sessions: &chat_sessions,
        chat_host: &chat_host,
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
    supervisor: &mut crate::middleware::domain::tools::mcp::mcp_retry::RetrySupervisor,
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    pass: crate::middleware::domain::tools::mcp_manager::McpPass,
) {
    use crate::middleware::domain::tools::mcp_manager::McpPass;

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
        crate::middleware::domain::tools::mcp::mcp_status::mark_retry_scheduled(
            &failures,
            id,
            scheduled.attempt,
            scheduled.delay_ms,
            None, // primary agent scope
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
    tx: &tokio::sync::mpsc::Sender<crate::middleware::domain::tools::mcp_manager::McpPass>,
    work_dir: &std::path::Path,
    node_token: Option<&str>,
) {
    let merged = crate::middleware::domain::agent::config::load_active_mcp_configs(work_dir);
    let tx = tx.clone();
    let reload_work_dir = work_dir.to_path_buf();
    // Owned so the spawned task outlives the `&str` borrow.
    let node_token = node_token.map(str::to_string);
    tokio::spawn(async move {
        // ADR-069: hot reload goes through the same reconcile+filter path as
        // startup — reconcile agent_mcp_tools.json against the live
        // tools/list, then expose only enabled tools.
        let pass = crate::middleware::domain::tools::mcp_manager::connect_mcp_with_reconcile_and_filter(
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
    action: crate::adapter::mqtt::control_handler::ControlAction,
) -> Option<(String, crate::middleware::domain::agent::inbound::InboundMessage)> {
    use crate::middleware::domain::agent::inbound::{InboundMessage, IntentEnvelope};
    use crate::adapter::mqtt::control_handler::ControlAction;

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
    config_publisher: &crate::adapter::mqtt::MqttAgentConfigPublisher,
    work_dir: &std::path::Path,
    what: &str,
) {
    match crate::middleware::domain::agent::config::load_agent_config(work_dir) {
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
    session_manager: &'a Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    chat_sessions: &'a Arc<crate::middleware::domain::agent::chat_router::ChatSessionManager>,
    /// ADR-135 §9: the chat agent's host slot (empty when the subagent plane is off).
    chat_host: &'a crate::adapter::http::server::SharedSubagentHostSlot,
    lifecycle_publisher: &'a crate::adapter::mqtt::MqttChunkPublisher,
    /// Re-publishes the retained `acowork/agents/{id}/config` snapshot — the
    /// "your per-agent view is stale" signal the Desktop answers by re-fetching
    /// `/tools`, `/mcp-tools` and `/skills`.
    config_publisher: &'a crate::adapter::mqtt::MqttAgentConfigPublisher,
    mqtt_dispatch_rx: tokio::sync::mpsc::UnboundedReceiver<(
        String,
        crate::middleware::domain::agent::inbound::InboundMessage,
    )>,
    mcp_startup_rx: Option<
        tokio::sync::mpsc::Receiver<crate::middleware::domain::tools::mcp_manager::McpPass>,
    >,
    mcp_runtime_tx: tokio::sync::mpsc::Sender<crate::middleware::domain::tools::mcp_manager::McpPass>,
    mcp_runtime_rx: tokio::sync::mpsc::Receiver<crate::middleware::domain::tools::mcp_manager::McpPass>,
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
    provider_update_rx: Option<tokio::sync::mpsc::UnboundedReceiver<crate::adapter::mqtt::client::ProviderUpdate>>,
    embedding_update_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::adapter::mqtt::client::EmbeddingUpdate>,
    >,
    /// ADR-055 §6.7 (Phase 4): the Node's LSP relay state. `None` without
    /// `--node-id` (standalone / Gateway-spawned) or without MQTT.
    lsps_update_rx: Option<
        tokio::sync::mpsc::UnboundedReceiver<crate::adapter::mqtt::client::LspRelayUpdate>,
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
    acceptance: &'a crate::middleware::domain::agent::intent_accept::AcceptanceReporter,
}

async fn mqtt_only_loop(deps: LoopDeps<'_>) -> Result<()> {
    let LoopDeps {
        session_manager,
        chat_sessions,
        chat_host,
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

    // A Runtime is killed passively — an app restart, an OOM — so a turn that was
    // in flight when it died never comes back on its own: the round stays open and
    // the Chat just shows idle. Replay those turns now, off the loop (opening a
    // session takes disk I/O), bounded to transcripts written in the last 30
    // minutes. An older round belongs to a session the owner already walked away
    // from, and replaying it would spend their tokens on a turn nobody waits for.
    // ponytail: the whole sweep runs under one `session_manager` lock, so a boot
    // with several crash tails serialises their opens. Correct, and a boot is once
    // per process — split the lock per session only if that ever gets slow.
    {
        let session_manager = std::sync::Arc::clone(session_manager);
        let work_dir = work_dir.clone();
        tokio::spawn(async move {
            let resumed = session_manager
                .lock()
                .await
                .resume_interrupted_turns(&work_dir, std::time::Duration::from_secs(30 * 60))
                .await;
            // Logged unconditionally: "the sweep found nothing" and "the sweep did
            // not run" look identical in a log that only reports successes, and the
            // difference is the whole diagnosis.
            tracing::info!(resumed, "crash resume: sweep finished");
        });
    }

    // A server whose switch is on must heal itself: a connect that fails in
    // the seconds after a wake sees a network that does not exist yet, and
    // nothing used to retry it — the panel stayed dead until a human pressed
    // 连接 (2026-12-06, 3.5h). The startup pass is already in flight.
    let mut mcp_retry = crate::middleware::domain::tools::mcp::mcp_retry::RetrySupervisor::new();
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
                            crate::middleware::domain::agent::inbound::InboundMessage::IntentMessage(env) => {
                                crate::middleware::domain::agent::intent_accept::acceptance_target(env)
                            }
                            _ => None,
                        };
                        let outcome = {
                            use crate::service::inbound_dispatch::InboundDispatchService;
                            InboundDispatchService::dispatch(
                                &crate::middleware::domain::dispatch::inbound_dispatch::RuntimeInboundDispatch,
                                session_manager,
                                chat_sessions,
                                Some(chat_host),
                                lifecycle_publisher,
                                session_id,
                                msg,
                                &work_dir,
                                node_token.unwrap_or(""),
                            )
                            .await
                        };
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
            _ = crate::middleware::domain::tools::mcp::mcp_retry::wait_until(mcp_retry.deadline()) => {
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
                            since_ms = crate::middleware::domain::tools::mcp::mcp_retry::PASS_ABANDON_MS,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::domain::dispatch::inbound_dispatch::{
        context_refs_with_material, finish_chat_turn, route_intent_inbound,
    };
    use crate::middleware::domain::agent::inbound::InboundMessage;
    use crate::adapter::mqtt::control_handler::ControlAction;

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

    use crate::middleware::domain::agent::chat_router::ChatSessionManager;
    use crate::middleware::domain::agent::inbound::IntentEnvelope;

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
        Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
        Arc<ChatSessionManager>,
    ) {
        use crate::middleware::domain::agent::agent_core::AgentCore;
        use crate::middleware::domain::agent::session::SessionManager;
        use crate::middleware::domain::tools::workspace_resolver::WorkspaceResolver;

        let config = crate::model::config::RuntimeConfig {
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
            Vec::<crate::middleware::domain::agent::agent_core::BuiltinToolEntry>::new(),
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
            None,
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
            None,
        )
        .await
        .expect("a claimed click cannot fail");

        // The parked turn holds the answer...
        let answer = rx.await.expect("the click wakes the parked turn");
        assert_eq!(
            answer,
            crate::middleware::domain::agent::chat_router::RouteAnswer::Continue {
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
            None,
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
            None,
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
        use crate::middleware::domain::agent::session::intent_routing::Target;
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
            None,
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
            None,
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
        let entry = |role: &str, content: &str| crate::middleware::domain::conversation::ConversationEntry {
            id: format!("{role}-{content}"),
            ts: "2026-11-04T00:00:00.000Z".to_string(),
            role: role.to_string(),
            content: content.to_string(),
            metadata: Some(serde_json::json!({
                crate::middleware::domain::conversation::rounds::META_KEY_ROUND_ID: "r:m-2"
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
        crate::middleware::domain::conversation::rounds::append_record(
            &crate::middleware::domain::conversation::rounds::rounds_path(&conv, "sess-a"),
            &crate::middleware::domain::conversation::rounds::RoundRecord {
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
        use crate::middleware::domain::agent::chat_router::runner::Outcome;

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
