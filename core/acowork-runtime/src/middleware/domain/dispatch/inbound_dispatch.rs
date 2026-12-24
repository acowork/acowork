//! Inbound message dispatch table.
//!
//! Moved out of `startup::gateway_loop` so that loop only polls. The match
//! arms and the intent-routing helpers are the previous function bodies.
//! The loop's tests call these helpers.

use std::sync::Arc;

use crate::service::inbound_dispatch::InboundDispatchService;

/// Loop entry. Holds no session state of its own.
pub struct RuntimeInboundDispatch;

#[async_trait::async_trait]
impl InboundDispatchService for RuntimeInboundDispatch {
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        &self,
        session_manager: &std::sync::Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
        chat_sessions: &std::sync::Arc<crate::middleware::domain::agent::chat_router::ChatSessionManager>,
        chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
        lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
        session_id: String,
        msg: crate::middleware::domain::agent::inbound::InboundMessage,
        work_dir: &std::path::Path,
        node_token: &str,
    ) -> crate::model::error::Result<()> {
        dispatch_inbound(
            session_manager,
            chat_sessions,
            chat_host,
            lifecycle_publisher,
            session_id,
            msg,
            work_dir,
            node_token,
        )
        .await
    }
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
// ponytail: 8 positional args — the chat host slot joined an already long list.
// A `DispatchDeps` struct is the upgrade path when a ninth arrives.
#[allow(clippy::too_many_arguments)]
async fn dispatch_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    chat_sessions: &Arc<crate::middleware::domain::agent::chat_router::ChatSessionManager>,
    chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
    lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
    session_id: String,
    msg: crate::middleware::domain::agent::inbound::InboundMessage,
    work_dir: &std::path::Path,
    node_token: &str,
) -> crate::model::error::Result<()> {
    use crate::middleware::domain::agent::inbound::InboundMessage;
    use crate::middleware::domain::agent::loop_::CompressionAction;
    use crate::middleware::domain::agent::session::SessionMessage;
    use crate::middleware::domain::cancellation::{CancellationReason, StopSource};
    use crate::model::error::RuntimeError;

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
                    chat_host,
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
            InboundMessage::UserOperation(crate::middleware::domain::agent::inbound::UserOp::UpdateRuntimeConfig(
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
            crate::middleware::domain::agent::inbound::UserOp::UpdateRuntimeConfig(overrides) => {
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
                chat_host,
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
                    surface: crate::middleware::domain::agent::intent_turn::TurnSurface::new(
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
pub(crate) async fn route_intent_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    chat_sessions: &Arc<crate::middleware::domain::agent::chat_router::ChatSessionManager>,
    designated_session_id: &str,
    msg: crate::middleware::domain::agent::inbound::InboundMessage,
    work_dir: &std::path::Path,
    node_token: &str,
    chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
) -> crate::model::error::Result<()> {
    use crate::middleware::domain::agent::inbound::InboundMessage;
    use crate::model::error::RuntimeError;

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
    if let Some(session_id) = crate::middleware::domain::agent::chat_router::runner::addressed_session(&env)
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
    if crate::middleware::domain::agent::chat_router::runner::is_chat_turn(&env)
        && !env.source_chat_session_id.is_empty()
        && crate::middleware::domain::agent::chat_router::runner::explicit_mention(&env)
        && !crate::middleware::domain::agent::chat_router::runner::force_new(&env)
        && crate::middleware::domain::agent::chat_router::runner::pinned_chat_refs(&env).is_empty()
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

    // ADR-135 §9 / D22: with the chat agent switched on the human's turn is an
    // ordinary session turn on the chat agent's own session — no router, no
    // execution session, no block. Everything below is the pre-ADR-135 path and
    // runs unchanged while the switch is off.
    if let Some(host) = chat_host
        && crate::middleware::domain::agent::chat_router::runner::is_chat_turn(&env)
        && crate::middleware::domain::agent::config::load_agent_config(work_dir)
            .ok()
            .flatten()
            .is_some_and(|c| c.chat_agent_enabled())
    {
        spawn_chat_agent_turn(host.clone(), env, work_dir.to_path_buf());
        return Ok(());
    }

    if crate::middleware::domain::agent::chat_router::runner::is_chat_turn(&env)
        && crate::middleware::domain::agent::chat_router::runner::router_enabled(work_dir)
    {
        let chat_id = env.source_chat_session_id.clone();
        let turn = crate::middleware::domain::agent::chat_router::PendingTurn {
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
/// ADR-135 §9 / D22: run a human's chat turn on the chat agent's own session
/// and write its answer into the group log.
///
/// Off the inbound loop (a chat turn is an LLM call — the loop must keep
/// reading MQTT), and one turn per message: no queue, no claim, because the
/// session itself serialises its turns and the human's next message is the next
/// answer row (§9.10 R2: one answer = one row, append-only).
fn spawn_chat_agent_turn(
    slot: crate::adapter::http::server::SharedSubagentHostSlot,
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
    work_dir: std::path::PathBuf,
) {
    tokio::spawn(async move {
        use crate::middleware::domain::package::subagent_host::{
            wait_for_subagent_turn, SubagentTurnResult,
        };
        let Some(host) = slot.read().await.clone() else {
            return;
        };

        let Some(text) =
            crate::middleware::domain::agent::chat_router::runner::chat_turn_prompt(&env, &work_dir)
        else {
            return;
        };
        // D22: the session key names the counterparty — group = the group chat
        // session id, private = the user. `route_intent_session` turns it into
        // `conv:chat:{private|group}:{id}`, so every turn of one counterparty
        // finds the same chat session.
        let kind = env
            .params
            .get("chat_kind")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let (surface, peer) = if crate::middleware::domain::agent::chat_router::prompt::is_group_surface(kind) {
            ("group", env.source_chat_session_id.clone())
        } else {
            ("private", env.from.clone())
        };
        let conversation_id = format!("chat:{surface}:{peer}");

        let coords =
            crate::middleware::domain::tools::builtin::intent_send::ChatExecuteCoords {
                chat_session_id: env.source_chat_session_id.clone(),
                to: env.from.clone(),
                chat_row_id: env.chat_row_id.clone(),
                execute_session_id: String::new(),
            };
        let turn = host
            .lock()
            .await
            .start_chat_turn(
                conversation_id,
                text,
                crate::middleware::domain::agent::intent_turn::attached_items_from_params(&env.params),
                coords,
            )
            .await;
        let mut turn = match turn {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "ADR-135: chat agent turn could not start");
                return;
            }
        };
        let wait = wait_for_subagent_turn(&mut turn).await;
        let reply = match &wait {
            SubagentTurnResult::Replied { content } => content.clone(),
            other => {
                tracing::warn!(result = ?other, "ADR-135: chat agent turn did not reply");
                String::new()
            }
        };
        // Release the host lock before the Gateway hop.
        let chat_session_id = turn.session_id.clone();
        let _ = host.lock().await.finish_dispatch(turn, wait).await;

        // §9.10 R2 #3/#4: a turn that delegated owes the group an answer — when
        // the model gave none, the runtime writes the receipt itself, and the
        // text carries no id of any kind (the group reads it, not a developer).
        let delegated = host.lock().await.chat_delegated(&chat_session_id).await;
        let Some(reply) =
            crate::middleware::domain::package::subagents::chat_turn_row_text(&reply, delegated)
        else {
            return;
        };
        if let Err(e) = host
            .lock()
            .await
            .append_chat_answer(
                &env.source_chat_session_id,
                &env.from,
                &reply,
                &env.message_id,
                &env.chat_row_id,
                &chat_session_id,
            )
            .await
        {
            tracing::warn!(error = %e, "ADR-135: chat answer row was not written");
        }
    });
}

/// Each turn runs in a task of its own: a panic inside one turn is observed as
/// an `Err` and the loop still reaches `finish_drain`, so no chat can be left
/// claimed with a queue nobody will drain.
fn spawn_chat_router_drain(
    session_manager: Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    chat_sessions: Arc<crate::middleware::domain::agent::chat_router::ChatSessionManager>,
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
                    crate::middleware::domain::agent::chat_router::runner::handle_intent(&sm, &cs, &envelope, &token)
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
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    outcome: crate::middleware::domain::agent::chat_router::runner::Outcome,
    designated_session_id: &str,
    envelope: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::model::error::Result<()> {
    use crate::middleware::domain::agent::chat_router::runner::Outcome;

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
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
    fresh: bool,
    work_dir: &std::path::Path,
) -> crate::model::error::Result<()> {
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
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    session_id: &str,
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::model::error::Result<()> {
    let chat_session_id = env.source_chat_session_id.clone();
    let initiator = env.from.clone();
    // Guard released before the delivery: `send_to_session` takes the same
    // lock, and a tokio Mutex is not reentrant.
    let target = {
        let mut guard = session_manager.lock().await;
        guard
            .chat_dispatch(
                &chat_session_id,
                crate::middleware::domain::agent::chat_router::tool::Target::Existing(session_id.to_string()),
                crate::middleware::domain::agent::session::intent_routing::SessionSeed::from_json(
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
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: &crate::middleware::domain::agent::inbound::IntentEnvelope,
    fresh: bool,
) -> crate::model::error::Result<(String, bool)> {
    use crate::middleware::domain::agent::session::intent_routing::routing_key;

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
    let seed = crate::middleware::domain::agent::session::intent_routing::SessionSeed::from_json(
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
        let continuation = if fresh || crate::middleware::domain::agent::chat_router::runner::force_new(env) {
            None
        } else {
            guard.chat_continuation(
                &env.source_chat_session_id,
                Some(env.from.as_str()).filter(|s| !s.is_empty()),
                chat_surface(env),
            )
        };
        let target = match continuation {
            Some(session_id) => crate::middleware::domain::agent::chat_router::tool::Target::Existing(session_id),
            None => crate::middleware::domain::agent::chat_router::tool::Target::New,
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
    env: &crate::middleware::domain::agent::inbound::IntentEnvelope,
) -> crate::middleware::domain::agent::session::chat_candidates::CandidateSurface {
    use crate::middleware::domain::agent::session::chat_candidates::CandidateSurface;

    let kind = env
        .params
        .get("chat_kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if crate::middleware::domain::agent::chat_router::prompt::is_group_surface(kind) {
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
pub(crate) fn context_refs_with_material(
    params: &serde_json::Value,
    work_dir: &std::path::Path,
) -> Vec<acowork_core::MessageRef> {
    let mut context_refs = crate::middleware::domain::agent::intent_turn::context_refs_from_params(params);
    let pinned = crate::middleware::domain::agent::chat_router::runner::pinned_chat_refs_from_params(params);
    if !pinned.is_empty() {
        context_refs.extend(
            crate::middleware::domain::agent::chat_router::runner::render_pinned_rounds(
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
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    target: (String, bool),
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
    work_dir: &std::path::Path,
) -> crate::model::error::Result<()> {
    use crate::middleware::domain::agent::inbound::IntentEnvelope;
    use crate::middleware::domain::agent::intent_turn::render_intent_message;
    use crate::middleware::domain::agent::session::RoutedIntent;
    use crate::middleware::domain::agent::session::SessionMessage;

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
    let assignment_brief = crate::middleware::domain::agent::intent_turn::extract_assignment_brief(&kind, &params);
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
    let display = crate::middleware::domain::agent::intent_turn::render_intent_display(&kind, &action, &params);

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
            && crate::middleware::domain::agent::intent_turn::turn_kind_semantics(&kind, &message_id).1,
        || crate::middleware::domain::agent::session_state::PendingIntent {
            message_id: message_id.clone(),
            from: from.clone(),
            preview: crate::middleware::domain::agent::session_state::pending_preview(
                &crate::middleware::domain::agent::session_state::preview_source(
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
    let surface = crate::middleware::domain::agent::intent_turn::TurnSurface::new(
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
            attached_items: crate::middleware::domain::agent::intent_turn::attached_items_from_params(&params)
                .unwrap_or_default(),
            // ADR-122 §4.3 D13: metadata only — the bytes are pulled by the
            // session task that runs the turn, never here (see the field's doc).
            transfer_attachments: crate::middleware::domain::agent::intent_turn::transfer_attachments_from_params(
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
pub(crate) fn not_opened_reason(
    manager: &crate::middleware::domain::agent::session::SessionManager,
    session_id: &str,
    work_dir: &std::path::Path,
) -> &'static str {
    match manager.get_lifecycle_state(session_id, work_dir) {
        crate::middleware::domain::agent::session::SessionLifecycleState::Closed => "session_closed",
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
pub(crate) fn spawn_session_not_opened(
    lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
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
pub(crate) async fn forward_to_session_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
    session_id: &str,
    attempted_command: &str,
    work_dir: &std::path::Path,
    msg: crate::middleware::domain::agent::inbound::InboundMessage,
) -> crate::model::error::Result<()> {
    use crate::model::error::RuntimeError;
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

