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
        chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
        lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
        session_id: String,
        msg: crate::middleware::domain::agent::inbound::InboundMessage,
        work_dir: &std::path::Path,
    ) -> crate::model::error::Result<()> {
        dispatch_inbound(
            session_manager,
            chat_host,
            lifecycle_publisher,
            session_id,
            msg,
            work_dir,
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
    chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
    lifecycle_publisher: &crate::adapter::mqtt::MqttChunkPublisher,
    session_id: String,
    msg: crate::middleware::domain::agent::inbound::InboundMessage,
    work_dir: &std::path::Path,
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
                    "",
                    msg,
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
                &session_id,
                msg,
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
            // ordering that makes it safe — test the turn gate and hand the
            // message over under it — is owned by
            // `SessionManager::send_chat_taking_effect_now`, next to the
            // session map it reads. This arm only chooses the delivery
            // primitive; it does not sequence the handoff itself.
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
                // Intent path interrupts. The handoff — join the running turn,
                // or open the next one when the gate is shut — belongs to
                // `send_chat_taking_effect_now`, not to this routing arm.
                let sent = if acowork_core::intent::TurnOrigin::Chat
                    .policy()
                    .supersedes(interrupt)
                {
                    // ADR-044 §4.5 (steer): "take effect now" no longer aborts
                    // the running turn — it joins it, at the next LLM call.
                    guard.send_chat_taking_effect_now(&session_id, message)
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
        // ADR-044 §4.5 (steer): `SessionManager::send_chat_taking_effect_now`
        // hands a steered message straight to the loop's inbound channel, so it
        // never travels through this routing funnel.
        InboundMessage::SteerChat(_) => {
            tracing::warn!(
                session_id = %session_id,
                "SteerChat reached the dispatch funnel — it belongs on the loop's inbound channel"
            );
            Ok(())
        }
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
/// ADR-135 §9: a human `user_message` from a Chat session is handed to the chat
/// host (a task of its own, [`spawn_chat_agent_turn`]); everything else goes
/// straight through [`route_intent_legacy`] on this task.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn route_intent_inbound(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    designated_session_id: &str,
    msg: crate::middleware::domain::agent::inbound::InboundMessage,
    chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
) -> crate::model::error::Result<()> {
    use crate::middleware::domain::agent::inbound::InboundMessage;
    use crate::model::error::RuntimeError;

    let InboundMessage::IntentMessage(env) = msg else {
        return Err(RuntimeError::Config(
            "route_intent_inbound called with a non-intent message".to_string(),
        ));
    };

    // ADR-135 §9 / D22 + D21 R1: the human's turn is an ordinary session turn on
    // the chat agent's own session — no router, no execution session, no block.
    //
    // A human never addresses an execution session: ADR-106 D6's addressing
    // ladder (levels 1–3) is retired (§9.5 / §9.7). If a session bound to this
    // chat could take the turn back, the chat agent would be skipped — and after
    // the first delegation there is exactly one bound session, so every later
    // message would land in that old execution session instead of reaching the
    // chat session that owns it.
    if let Some(host) = chat_host
        && crate::middleware::domain::agent::chat_turn::is_chat_turn(&env)
    {
        spawn_chat_agent_turn(host.clone(), env);
        return Ok(());
    }

    // No chat host (boot race / test harness without the manager): the
    // deterministic route. Every other turn — PM dispatches, agent-agent
    // intents, responses, cron — takes it too.
    route_intent_legacy(session_manager, designated_session_id, env).await
}

/// Ids for the Chat answer row that settles a human send.
///
/// Returns `(answer_message_id, in_reply_to)`. The answer id is always fresh;
/// `in_reply_to` is the human row (`chat_row_id`, else the delivery
/// `message_id`). Reusing the human id as the answer's `message_id` makes the
/// user-service store return the existing user_message under idempotency and
/// write nothing — which is exactly how "conversation has a reply, Chat UI
/// stays working on it" showed up in the wild.
fn chat_answer_row_ids(message_id: &str, chat_row_id: &str) -> (String, String) {
    let answer_message_id = uuid::Uuid::new_v4().to_string();
    let row = chat_row_id.trim();
    let in_reply_to = if !row.is_empty() {
        row.to_string()
    } else {
        message_id.to_string()
    };
    (answer_message_id, in_reply_to)
}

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
) {
    tokio::spawn(async move {
        use crate::middleware::domain::package::subagent_host::{
            wait_for_subagent_turn, SubagentTurnResult,
        };
        let Some(host) = slot.read().await.clone() else {
            return;
        };

        let Some(text) =
            crate::middleware::domain::agent::chat_turn::chat_turn_prompt(&env)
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
        let (surface, peer) = if crate::middleware::domain::agent::chat_turn::is_group_surface(kind) {
            ("group", env.source_chat_session_id.clone())
        } else {
            ("private", env.from.clone())
        };
        let conversation_id = format!("chat:{surface}:{peer}");
        // ADR-138 §7.3: one turn at a time per chat session. Taken *outside*
        // the host lock (see `chat_turn_gate`) and held until `finish_dispatch`
        // returns, so the terminal hub's single waiter is never stolen. A
        // second delivery waits here instead of racing the first.
        let serial = crate::middleware::domain::package::subagent_host::chat_turn_gate(
            &host,
            &conversation_id,
        )
        .await;

        // Gateway keys the chat delivery on the human row id (`message_id` ==
        // `chat_row_id`). The answer row must mint its own id and thread via
        // `in_reply_to` — reusing the human id is a silent store dedup, so the
        // Chat log never gains an agent_message and the UI stays on
        // "working on it" forever (delivery.answered stays false).
        let (answer_message_id, in_reply_to) =
            chat_answer_row_ids(&env.message_id, &env.chat_row_id);

        let coords =
            crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection {
                chat_session_id: env.source_chat_session_id.clone(),
                to: env.from.clone(),
                chat_row_id: in_reply_to.clone(),
                // ADR-138 D8: mint before the turn so `topic(invite|conclude)`
                // can bind to this id and flush only after the row lands.
                answer_row_id: answer_message_id.clone(),
                ..Default::default()
            };
        // Design 27 §4.2.1: an uploaded Chat attachment (a pasted screenshot, a
        // paperclip file) rides the envelope as an id only, so the chat face
        // pulls the bytes into the chat host's `files/` dir — the same hop an
        // execution session takes — and hands them to the turn beside the
        // human's workspace references. Without it the agent is told a filename
        // that exists nowhere and answers "找不到这张图片".
        // A group fan-out's per-target `message_id` names no durable row; the
        // shared `user_message` (`in_reply_to`) carries the attachments there.
        let attach_coord = if env.in_reply_to.trim().is_empty() {
            env.message_id.as_str()
        } else {
            env.in_reply_to.as_str()
        };
        let uploads = host
            .lock()
            .await
            .pull_chat_uploads(
                &env.source_chat_session_id,
                &env.chat_attachment_ids,
                attach_coord,
            )
            .await;
        let mut attached = uploads;
        attached.extend(
            crate::middleware::domain::agent::intent_turn::attached_items_from_params(&env.params)
                .unwrap_or_default(),
        );
        let turn = host
            .lock()
            .await
            .start_chat_turn_in_topic(
                conversation_id,
                text,
                (!attached.is_empty()).then_some(attached),
                coords,
                // ADR-138 §7.2: which topic this answer belongs to — the chat
                // host session is per (agent, group) and cannot know.
                crate::middleware::domain::agent::chat_turn::panel_facts(&env)
                    .map(|p| p.root)
                    .filter(|r| !r.is_empty()),
            )
            .await;
        let mut turn = match turn {
            Ok(t) => t,
            // ADR-135 D22 §9.8 #20: Gateway redelivery of the same human row —
            // the chat session already has that inbound; do not append again.
            Err(crate::middleware::domain::package::subagent_host::ChatTurnError::AlreadySeen) => {
                return
            }
            Err(e) => {
                // Still write a Chat answer: without it the human's send
                // stays "working on it" and the failure only lives in logs.
                tracing::warn!(error = %e, "ADR-135: chat agent turn could not start");
                let body = crate::middleware::domain::package::subagents::chat_turn_failure_text(
                    &e.to_string(),
                );
                if let Err(write_err) = host
                    .lock()
                    .await
                    .append_chat_answer(
                        &env.source_chat_session_id,
                        &env.from,
                        &body,
                        &answer_message_id,
                        &in_reply_to,
                        "",
                    )
                    .await
                {
                    tracing::warn!(
                        error = %write_err,
                        "ADR-135: chat failure answer row was not written"
                    );
                }
                return;
            }
        };
        let wait = wait_for_subagent_turn(&mut turn).await;
        // A turn that did not reply still owes the Chat a row — otherwise the
        // human's message never settles (delivery.answered stays false) and
        // the UI keeps "working on it" while the conversation file alone
        // holds `turn_failed`. Match the success path: one answer = one row.
        let reply = match &wait {
            SubagentTurnResult::Replied { content } => content.clone(),
            SubagentTurnResult::Failed { reason } => {
                tracing::warn!(reason = %reason, "ADR-135: chat agent turn failed");
                crate::middleware::domain::package::subagents::chat_turn_failure_text(reason)
            }
            SubagentTurnResult::Timeout => {
                tracing::warn!("ADR-135: chat agent turn timed out");
                crate::middleware::domain::package::subagents::chat_turn_failure_text("timed out")
            }
            SubagentTurnResult::ParentInterrupted => {
                tracing::warn!("ADR-135: chat agent turn interrupted");
                crate::middleware::domain::package::subagents::chat_turn_failure_text(
                    "interrupted",
                )
            }
        };
        // Release the host lock before the Gateway hop.
        let chat_session_id = turn.session_id.clone();
        let _ = host.lock().await.finish_dispatch(turn, wait).await;
        // ADR-138 §7.3: the turn is over — release the chat-session gate so a
        // waiting delivery starts now. Before the answer row write on purpose:
        // the group log hop is not part of the turn.
        drop(serial);

        // §9.10 R2 #3/#4/#6: one group row per turn. The body is every
        // non-empty assistant text of this host turn joined with blank lines
        // (prose beside `topic` + post-tool follow-up) — not only Done.content,
        // which is just the last TextResponse and dropped the long reply when
        // the model called a tool mid-turn. Thought / tool_call stay on the
        // host transcript only. Failure text above is already non-empty, so
        // the receipt synthesis only runs when a successful turn left blank.
        let reply = host
            .lock()
            .await
            .chat_turn_projection_text(&chat_session_id, &reply)
            .await;
        let delegated = host.lock().await.chat_delegated(&chat_session_id).await;
        let Some(reply) =
            crate::middleware::domain::package::subagents::chat_turn_row_text(&reply, delegated)
        else {
            // No group row → deferred topic(invite|conclude) cannot flush.
            host.lock()
                .await
                .discard_pending_topic_actions(&chat_session_id)
                .await;
            return;
        };
        if let Err(e) = host
            .lock()
            .await
            .append_chat_answer(
                &env.source_chat_session_id,
                &env.from,
                &reply,
                &answer_message_id,
                &in_reply_to,
                &chat_session_id,
            )
            .await
        {
            tracing::warn!(error = %e, "ADR-135: chat answer row was not written");
            host.lock()
                .await
                .discard_pending_topic_actions(&chat_session_id)
                .await;
        } else {
            // ADR-138 D8: host `topic(invite|conclude)` ran mid-turn against a
            // row that did not exist yet — flush now that the answer is durable.
            if let Err(e) = host
                .lock()
                .await
                .flush_pending_topic_invites(&chat_session_id)
                .await
            {
                tracing::warn!(
                    error = %e,
                    chat_session = %chat_session_id,
                    "ADR-138: deferred topic invite/conclude flush failed"
                );
            }
        }
    });
}

/// The deterministic route that existed before ADR-099: registry key →
/// execution session → `SessionMessage::Intent`.
///
/// The path every non-chat turn takes (PM dispatches, agent-agent intents,
/// responses, cron), and the one a chat turn falls back to when no chat host is
/// available.
async fn route_intent_legacy(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
) -> crate::model::error::Result<()> {
    let target = resolve_legacy_route(session_manager, designated_session_id, &env).await?;
    deliver_intent_turn(session_manager, target, env).await
}

/// Which execution session the deterministic route delivers into, and whether
/// this call created it (`opened_new`, ADR-106 D3).
async fn resolve_legacy_route(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    designated_session_id: &str,
    env: &crate::middleware::domain::agent::inbound::IntentEnvelope,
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
    // ADR-138 §7.1: a delivery carrying `params.panel.root` opens (or
    // continues) an execution session that belongs to that discussion topic.
    let panel_root = crate::middleware::domain::agent::chat_turn::panel_facts(env)
        .map(|p| p.root)
        .filter(|r| !r.is_empty());
    let is_chat_human =
        origin.policy().router_eligible && !env.source_chat_session_id.is_empty();
    if is_chat_human {
        // ADR-135 D21 R1: a human's message opens work through the chat agent,
        // never by continuing a session bound to the chat (the retired D6
        // ladder). With no chat host left to take the turn, the work starts in a
        // fresh execution session bound to this chat, so the reply still lands
        // somewhere the human's next message can reach through the chat session.
        session_manager
            .lock()
            .await
            .chat_dispatch(
                &env.source_chat_session_id,
                crate::middleware::domain::agent::session::intent_routing::Target::New,
                seed,
                Some(env.from.as_str()),
                panel_root.as_deref(),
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
                panel_root.as_deref(),
            )
            .await
    }
}

/// Hand one intent to the session the routing stage chose.
///
/// Split out of [`route_intent_legacy`] so the registry path (levels 4–5) and
/// the chat fallback share one delivery — and therefore one pending-queue
/// record, one [`TurnSurface`], and one `opened_new` stamp.
async fn deliver_intent_turn(
    session_manager: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    target: (String, bool),
    env: Box<crate::middleware::domain::agent::inbound::IntentEnvelope>,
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
    let context_refs = crate::middleware::domain::agent::intent_turn::context_refs_from_params(&params);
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

#[cfg(test)]
mod chat_answer_row_ids_tests {
    use super::chat_answer_row_ids;

    #[test]
    fn answer_id_is_not_the_human_row_id() {
        let human = "892dedf3-38f8-4168-878e-8bdcc144c1f3";
        // Chat delivery uses one coordinate for message_id and chat_row_id.
        let (answer, in_reply_to) = chat_answer_row_ids(human, human);
        assert_ne!(answer, human, "reusing the human id silently dedups the append");
        assert_eq!(in_reply_to, human);
        let (answer2, in_reply_to2) = chat_answer_row_ids(human, "");
        assert_ne!(answer2, human);
        assert_eq!(in_reply_to2, human);
        let (answer3, in_reply_to3) = chat_answer_row_ids("intent-x", "row-y");
        assert_ne!(answer3, "intent-x");
        assert_ne!(answer3, "row-y");
        assert_eq!(in_reply_to3, "row-y");
    }

    #[test]
    fn chat_give_up_failure_text_settles_like_append() {
        // After fast-tier GiveUp the dispatch layer still owes a Chat row.
        // The body is failure text; the ids must still be the settle pair.
        let human = "m-give-up";
        let (answer_id, in_reply_to) = chat_answer_row_ids(human, human);
        let body = crate::middleware::domain::package::subagents::chat_turn_failure_text(
            "network error after retries",
        );
        let row = crate::middleware::domain::package::subagents::chat_turn_row_text(&body, false);
        assert_eq!(row.as_deref(), Some(body.as_str()));
        assert_ne!(answer_id, human);
        assert_eq!(in_reply_to, human);
    }
}

#[cfg(test)]
mod chat_turn_routing_tests {
    use std::sync::Arc;

    use super::*;
    use crate::adapter::http::server::SharedSubagentHostSlot;
    use crate::middleware::domain::agent::inbound::{InboundMessage, IntentEnvelope};
    use crate::middleware::domain::agent::session::intent_routing::Target;
    use crate::middleware::domain::agent::session::session_manager::{
        SessionManager, SessionManagerConfig,
    };

    /// A group `@` from a human, shaped exactly as the Gateway delivers one.
    fn group_mention() -> IntentEnvelope {
        IntentEnvelope {
            from: "u-alice".to_string(),
            action: "chat".to_string(),
            params: serde_json::json!({
                "message": "再帮我看看这个文件",
                "chat_kind": "project_group",
            }),
            message_id: "m-2".to_string(),
            conversation_id: String::new(),
            source_chat_session_id: "cs-group-1".to_string(),
            repo: String::new(),
            session_config_json: String::new(),
            kind: "user_message".to_string(),
            in_reply_to: "row-1".to_string(),
            status: String::new(),
            has_human: Some(true),
            chat_attachment_ids: Vec::new(),
            chat_row_id: "row-2".to_string(),
            aware_users: Vec::new(),
            interrupt: None,
        }
    }

    fn test_manager(tag: &str) -> (Arc<tokio::sync::Mutex<SessionManager>>, std::path::PathBuf) {
        let work_dir = std::env::temp_dir().join(format!("acowork-{tag}-{}", uuid::Uuid::new_v4()));
        let config = crate::model::config::RuntimeConfig {
            work_dir: work_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.chat_routing"
            version = "1.0.0"
            name = "Test chat routing"
            description = "Pin that a human chat turn reaches the chat agent only"
            author = "test"
            runtime_version = "0.1.0"

            [llm]
            provider = "mock"
            model = "test-model"
            "#,
        )
        .unwrap();
        let provider = Arc::new(acowork_core::providers::mock::MockProvider::single_text("test"));
        let core = Arc::new(crate::middleware::domain::agent::agent_core::AgentCore::new(
            config,
            manifest,
            provider,
            Vec::<crate::middleware::domain::agent::agent_core::BuiltinToolEntry>::new(),
        ));
        let mut manager = SessionManager::new(core, SessionManagerConfig::default());
        manager.set_resolver(Arc::new(std::sync::RwLock::new(
            crate::middleware::domain::tools::wrappers::WorkspaceResolver::new_for_test(vec![]),
        )));
        (Arc::new(tokio::sync::Mutex::new(manager)), work_dir)
    }

    /// ADR-135 D21 R1: a human's message never continues an execution session
    /// the chat happens to have bound — the retired ADR-106 D6 ladder did
    /// exactly that (one bound session = "the continuation is a fact"), which
    /// meant that after the chat agent's first delegation every later `@` in the
    /// group ran inside that old execution session and the chat session was
    /// skipped for good.
    ///
    /// The assertion that fails on a reintroduced ladder is the fallback half:
    /// with exactly one bound session on the chat, "there is one candidate, so
    /// continue it" would name `bound` and report `opened_new = false`, while
    /// this fixture demands a fresh session. Whether the chat host's own turn
    /// ran is not observable from here — the spawned host turn needs a real
    /// subagent host and the execution session's channel is never drained in
    /// this harness.
    #[tokio::test]
    async fn a_group_mention_with_one_bound_session_never_continues_it() {
        let (manager, work_dir) = test_manager("chat-routing");
        // The chat's one bound session — the precondition the old ladder read as
        // "there is exactly one candidate, continue it".
        let (bound, _) = manager
            .lock()
            .await
            .chat_dispatch("cs-group-1", Target::New, None, Some("u-alice"), None)
            .await
            .expect("the chat's exec session");
        let host_slot: SharedSubagentHostSlot = Arc::new(tokio::sync::RwLock::new(None));

        // A chat host present: the human's turn is handed to it.
        route_intent_inbound(
            &manager,
            "",
            InboundMessage::IntentMessage(Box::new(group_mention())),
            Some(&host_slot),
        )
        .await
        .expect("the chat host takes the turn");

        // No chat host: the turn still may not continue the bound session — it
        // opens one of its own, bound to this chat.
        let (fallback, opened_new) = resolve_legacy_route(&manager, "", &group_mention())
            .await
            .expect("the fallback routes");
        assert!(opened_new, "a human chat turn never continues an execution session");
        assert_ne!(fallback, bound);

        let _ = std::fs::remove_dir_all(&work_dir);
    }
}
