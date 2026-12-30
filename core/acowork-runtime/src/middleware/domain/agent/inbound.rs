//! Inbound message queue for external message injection
//!
//! Allows external sources (Gateway, cross-agent intents, system notifications)
//! to inject messages into the agent loop without blocking the main execution.

use serde::{Deserialize, Serialize};

use crate::middleware::domain::agent::session::session_manager::RuntimeConfigOverrides;

/// Maximum payload size in bytes for inbound message text content.
/// Messages exceeding this limit will be truncated.
const MAX_INBOUND_PAYLOAD_SIZE: usize = 4096;

/// Truncate a string to at most `max_bytes` bytes, ensuring we don't split
/// a multi-byte UTF-8 character.
fn truncate_to_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    // Find the last valid char boundary within max_bytes
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Truncate a serde_json::Value's string representation to `max_bytes` bytes,
/// ensuring we don't split a multi-byte UTF-8 character.
fn truncate_json_to_bytes(val: &serde_json::Value, max_bytes: usize) -> serde_json::Value {
    let s = val.to_string();
    if s.len() <= max_bytes {
        return val.clone();
    }
    let truncated = truncate_to_bytes(&s, max_bytes);
    serde_json::Value::String(truncated)
}

/// User-initiated operations that take effect immediately via
/// the `send_inbound()` fast channel, bypassing SessionTask's
/// main message loop. This guarantees delivery even while the
/// agent loop is mid-execution (streaming or running tools).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UserOp {
    /// Stop the current agent loop iteration.
    StopLoop { reason: String },
    /// Continue execution after iteration limit was reached.
    /// Resets the iteration counter and resumes the agent loop.
    ContinueLoop { reason: String },
    /// Tool approval decision from user (shell command risk confirmation).
    ApprovalDecision {
        request_id: String,
        approved: bool,
        allow_all_session: bool,
        reason: Option<String>,
    },
    /// User's answer to an ask_user_question prompt.
    QuestionAnswer { request_id: String, answer: String },
    /// ADR-045: Cancel a single in-flight tool execution. The iteration
    /// continues normally; the cancelled tool returns a "Cancelled by user"
    /// result so the LLM can react. Unknown tool_call_id is a no-op
    /// (race vs. tool natural completion).
    CancelTool { tool_call_id: String },
    /// Apply runtime configuration changes immediately.
    ///
    /// Agent-scoped (not session-scoped):
    /// `gateway_loop::dispatch_inbound` routes this variant at BOTH
    /// routing levels (system-level `""` and per-session) through
    /// `SessionManager::apply_runtime_config_override`, which updates
    /// (1) the shared `AgentCore` template - so sessions created LATER
    /// inherit the new values, (2) the `runtime_overrides` cache - so
    /// every newly spawned `SessionTask::new` re-applies them on its
    /// per-session `core_mut`, (3) every active SessionTask's
    /// `ContextBuilder` (via the `SessionMessage::UpdateRuntimeConfig`
    /// broadcast - the LLM sees the new tool_definitions on the next
    /// `build_chat_request`), and (4) mid-execution AgentLoops via the
    /// inbound fast channel (`AgentLoop::apply_runtime_config` ->
    /// `core.apply_runtime_config`). ADR-052 §3.5.
    UpdateRuntimeConfig(Box<RuntimeConfigOverrides>),
}

/// Design doc 27 §3.2 intent envelope (tech-debt plan PR-D).
///
/// `message_id` is the Gateway-stable identity (mailbox key),
/// `conversation_id` / `source_chat_session_id` are empty until
/// Phase 2, and `repo` is a Gateway-validated source-side authorized
/// repo the target may work in. All optional (defaulted) so existing
/// serialized forms still deserialize.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntentEnvelope {
    pub from: String,
    pub action: String,
    pub params: serde_json::Value,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub source_chat_session_id: String,
    #[serde(default)]
    pub repo: String,
    /// Initiator's `session_config` suggestion (design 27 §4.5); consumed
    /// at execution-session creation only, never rendered into the turn.
    #[serde(default)]
    pub session_config_json: String,
    /// "request" | "response" | "user_message" (design 27 §5.4.5 R2,
    /// §5.4.4: a human Chat-session message routed through the Intent
    /// transport); empty = request.
    #[serde(default)]
    pub kind: String,
    /// For a response: the request message id this answers.
    #[serde(default)]
    pub in_reply_to: String,
    /// For a response: outcome (§7.1); empty = completed.
    #[serde(default)]
    pub status: String,
    /// Design 27 §5.5.4 / plan 2b.3: whether the source Chat session has
    /// a human participant who can answer a decision card. `None` =
    /// unknown → human-facing tools stay available (fail open).
    #[serde(default)]
    pub has_human: Option<bool>,
    /// Durable Chat attachment ids referenced by this Intent's user_message.
    #[serde(default)]
    pub chat_attachment_ids: Vec<String>,
    /// The durable Chat row this delivery opens or answers, declared by the
    /// producer that wrote it (ADR-106 D3, rev. 2026-11-06).
    ///
    /// Declared, never derived. The Gateway is the only party that writes Chat
    /// rows, so it is the only party that knows the coordinate; the Runtime
    /// used to reconstruct it from `in_reply_to`-or-`message_id`, and every
    /// case where that reconstruction met a producer it did not expect became a
    /// dangling coordinate (a card under a per-target fan-out uuid, a round
    /// under a `pm-` mailbox id). Empty = this delivery has no Chat row (an
    /// agent-to-agent request, a cron wake): the turn is an *origin* and the
    /// reference row it writes stays unthreaded, which is the truth.
    #[serde(default)]
    pub chat_row_id: String,
    /// ADR-076 §决策 4 (rev.): human accounts with read-only awareness of
    /// the session this intent creates (see `ControlAction::IntentReceived`).
    /// `route_intent_session` stamps it onto a newly created session's meta
    /// via `set_aware_users`; a follow-up to an existing session ignores it.
    #[serde(default)]
    pub aware_users: Vec<String>,
    /// One-step send, declared by the sender for THIS turn (wire field 18):
    /// `Some(true)` take effect now, `Some(false)` park it in the pending queue,
    /// `None` express no choice and let the origin decide.
    ///
    /// A request, not a permission. Both delivery sites resolve it through
    /// `TurnOrigin::parse(&kind).policy().supersedes(..)`, so a peer's
    /// `intent_send` cannot abort the run a human is watching, and an older
    /// sender (absent = `None`) keeps the unified behaviour rather than falling
    /// back to the queue.
    #[serde(default)]
    pub interrupt: Option<bool>,
    // ADR-100 Rev. 8: the execution-view pin (`for_execution_session`) is gone.
    // A message composed inside an execution session is a session-scoped write
    // (`InboundMessage::ChatMessage` over HTTP), never an Intent envelope, so
    // there is no delivery target to name here — and equally no path from a
    // human utterance into `dispatch(new)`.
}

/// ADR-044 §4.5 (steer): a human chat message that arrived while a turn was
/// running, carried on the fast channel into the AgentLoop so the *running*
/// turn sees it at its next LLM call instead of it aborting that turn and
/// opening one of its own.
///
/// It carries what the transcript needs and nothing else: no `surface` and no
/// `chat_trigger_row_id`, because this message opens no round — it joins the
/// one that is already open, and its row is written under the id the client
/// already shows.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteerChat {
    pub content: String,
    pub message_id: String,
    /// Per-turn skill instructions (already resolved against the agent's
    /// `SkillRegistry` by the dispatch funnel, never client-supplied).
    pub active_skill: Option<String>,
    pub attached_items: Option<Vec<acowork_core::protocol::AttachedItem>>,
    pub content_parts: Option<Vec<acowork_core::providers::traits::ContentPart>>,
    /// Who typed it, when that is not the session's own initiator — rides to
    /// the row's `metadata.speaker`.
    pub speaker: Option<acowork_core::turn_speaker::TurnSpeaker>,
}

/// Messages that can be injected into the agent loop from external sources.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum InboundMessage {
    /// Direct user message
    UserMessage(String),
    /// ADR-044 §4.5: a human chat message that joined the running turn.
    SteerChat(Box<SteerChat>),
    /// System notification (identity update, capability change, etc.)
    SystemNotification {
        notification_type: String,
        data: serde_json::Value,
    },
    /// Cross-agent intent message (design doc 27 §4.2.3 envelope).
    ///
    /// Boxed payload: the envelope carries ~11 string fields, which would
    /// otherwise dominate every `InboundMessage` slot (`clippy::large_enum_variant`).
    IntentMessage(Box<IntentEnvelope>),
    /// Stop signal to stop the current agent loop iteration
    Stop { reason: String },
    /// ADR-034: Continue execution after iteration limit was reached.
    /// Resets the iteration counter and resumes the agent loop.
    /// Carries `session_id` so MQTT dispatch can route via the
    /// same channel used by gRPC era (no change of semantics).
    ContinueExecution {
        /// ADR-034: session_id for routing (Phase 2 may deprecate).
        session_id: String,
        /// Reason for continuing (optional, for logging).
        reason: String,
    },
    /// Plan D5: re-run the session's last turn in place.
    ///
    /// The recovery path for a turn that ended `failed` on something the human
    /// can fix: the reported case is a run parked on a model with no quota,
    /// where the only writer used to be the agent that dispatched the work —
    /// which is told "failed" and never retries. Configuration is not part of
    /// this message: the caller changes the model through
    /// `PUT /sessions/{sid}/config` and then asks for the retry, so the two
    /// facts stay separate and a retry that changes nothing is still meaningful.
    ///
    /// It reuses [`crate::middleware::domain::agent::loop_::AgentLoop::replay`], which does **not**
    /// append or rewrite the `user` row: the turn keeps its `message_id` and
    /// therefore its round, so the transcript gains an answer instead of a
    /// duplicate question.
    RetryTurn {
        /// Session to re-run; carried for routing parity with the other
        /// session-scoped control messages.
        session_id: String,
    },
    /// ADR-034: Tool approval decision from user (shell command risk confirmation).
    /// Delivered by Gateway after user clicks Allow/Deny in the Desktop App.
    /// Carries `session_id` for parity with proto Message.
    ApprovalDecision {
        /// The approval request ID (matches ChunkEvent::ToolApprovalNeeded)
        request_id: String,
        /// Whether the user approved the tool execution
        approved: bool,
        /// Whether to always allow for this session
        allow_all_session: bool,
        /// Optional reason for denial
        reason: Option<String>,
        /// ADR-034: session_id for routing (Phase 2 may deprecate).
        session_id: String,
    },
    /// User's answer to an ask_user_question prompt.
    /// Delivered by Gateway after the user selects an option or types free text.
    /// Carries `session_id` for parity with proto Message.
    QuestionAnswer {
        /// The request ID (matches ChunkEvent::AskQuestion)
        request_id: String,
        /// The user's answer:
        /// - If they chose a pre-defined option: the option's label
        /// - If they typed free text (via "Other"): their free-text input
        answer: String,
        /// ADR-034: session_id for routing (Phase 2 may deprecate).
        session_id: String,
    },
    /// ADR-034 §8 Phase 1C placeholder (Phase 2 adds business logic):
    /// user-initiated compress action. `compress_type` is the prost-generated
    /// `CompressType` i32: 0=UNSPECIFIED, 1=SUMMARY, 2=TOOL_RESULTS.
    /// Phase 2 will dispatch to `SessionMessage::CompressAction(CompressionAction)`.
    CompressAction {
        session_id: String,
        compress_type: i32,
    },
    /// Unified user operation delivered via the fast `send_inbound()`
    /// channel.  These bypass SessionTask's message loop and are
    /// consumed by `poll_stop()` / `drain_inbound_queue()` for
    /// immediate in-flight effect.
    UserOperation(UserOp),
    /// ADR-034 Phase 7: User chat message from MQTT SendMessage.
    /// Carries content and message_id for SessionMessage::ChatMessage.
    /// Also carries raw params_json so the handler can extract
    /// attached_items / skill_instructions / content_parts, and the
    /// `command` (skill name for per-turn skill injection — resolved
    /// against the agent's SkillRegistry by the handler; the runtime is
    /// the authoritative source of skill instructions, never the client).
    ChatMessage {
        content: String,
        message_id: String,
        /// ADR-106 revision (2026-11-16): the Chat row id the sending surface
        /// claims already holds these same words (see the matching field on
        /// `SessionMessage::ChatMessage`). Only the HTTP write path can carry
        /// one — the MQTT path has no such producer, and the Runtime's
        /// execution-surface branch drops the claim unless the round really
        /// opens a chat-bound session.
        chat_trigger_row_id: String,
        command: String,
        params_json: String,
        /// The account that typed this message, when the transport carries one
        /// (the Gateway's verified `x-user-id` scope on
        /// `POST /sessions/{sid}/messages`). Empty for the MQTT path, which
        /// carries no identity.
        ///
        /// It becomes the turn's `answerable_by`: a chat-bound execution
        /// session writes an interactive card into its chat, and a card with
        /// nobody to answer it is a dead button, so without this the card is
        /// not written at all.
        answerable_by: String,
        /// Who actually typed this turn (plan D3), already resolved by the
        /// write entry that knows the verified caller and the session's
        /// initiator. `None` = nothing to announce: the MQTT path carries no
        /// identity, and the ordinary case (the initiator typing into their own
        /// session) must stay invisible.
        ///
        /// It travels with the message rather than being recomputed at the row
        /// write, because by then the caller uid is gone: `SessionMessage` and
        /// the loop know the session, not the account that pressed Enter.
        speaker: Option<acowork_core::turn_speaker::TurnSpeaker>,
        /// The human sent this message from a surface that was showing a
        /// running turn, and expects it to take effect now rather than after
        /// that turn finishes (plan: one-step send, superseding the desktop's
        /// former "queue, then press stop again" two-click flow).
        ///
        /// Tri-state, and the SAME representation the Intent transport carries
        /// (`IntentEnvelope::interrupt`): `None` = the sender expressed no
        /// choice, so the turn's origin decides — a human Chat turn takes
        /// effect now. `Some(false)` is an explicit "let it finish, queue
        /// this"; `Some(true)` asks for the abort outright. One rule with one
        /// absent-default, so a producer that omits the field cannot regress
        /// to the queue on this transport while the Intent transport
        /// interrupts (the waiting-queue defect, 2026-11-24).
        ///
        /// Resolved by `gateway_loop::dispatch_inbound` through
        /// `TurnOrigin::Chat.policy().supersedes(..)` — the same ceiling the
        /// routed transports use — and the ordering (capture the running
        /// request's cancel generation, hand the message off, only then cancel
        /// that captured generation) is owned by
        /// `SessionManager::send_to_session_superseding`. The turn that was
        /// running when the message arrived ends; the message opens the next.
        #[serde(default)]
        interrupt: Option<bool>,
    },
    /// ADR-029 + ADR-052: agent-level builtin-tool enabled-flag update.
    ///
    /// `gateway_loop::dispatch_inbound` routes this variant at BOTH
    /// routing levels (system-level `""` and per-session) through
    /// `SessionManager::apply_builtin_tools_enabled`, which updates
    /// (1) the shared `AgentCore` template - so sessions opened LATER
    /// inherit the new enabled flags via the same shared policy helper
    /// (`AgentCore::apply_builtin_enabled_entries`), (2) every active
    /// session's `builtin_tools` enabled flags (via the
    /// `SessionMessage::UpdateBuiltinTools` broadcast - which in turn
    /// triggers the dispatch-list + LLM `tool_definitions` atomic
    /// rebuild in `session_task::apply_builtin_tools_update`).
    UpdateBuiltinTools {
        entries: Vec<crate::middleware::domain::agent::config::AgentToolEntry>,
    },
    /// ADR-063 §3.7.6: agent-level main-dialog system prompt update.
    ///
    /// Produced by the L2 reload endpoint (`POST /agents/{id}/prompts/reload`
    /// in `http::prompts`) after it rebuilds the main dialog system prompt
    /// from `prompts/*.md` (including the required `system.md`). Routed
    /// system-level (`session_id ""`) through
    /// `SessionManager::apply_system_prompt`, which updates the shared
    /// template (so sessions opened LATER inherit the new value) and
    /// broadcasts `SessionMessage::UpdateSystemPrompt` to every active
    /// session's `ContextBuilder` — so editing `system.md` takes effect
    /// immediately, without an agent restart.
    UpdateSystemPrompt { system_prompt: String },
    /// ADR-094: agent-level Progressive-mode skills summary update.
    /// `None` clears the section (Manual mode hot-toggle). Mirrors
    /// the `UpdateSystemPrompt` shape and lifecycle: agent-scoped
    /// template + per-session broadcast via
    /// `SessionManager::apply_skill_instructions`. Without this,
    /// `rebuild_and_dispatch_system_prompt` (HTTP hot-reload) would
    /// silently drop the skills section in Progressive mode because
    /// `SystemPromptParts.base` no longer embeds it.
    UpdateSkillInstructions { instructions: Option<String> },
    /// Replace the agent-wide immutable skill registry snapshot after package reload.
    UpdateSkillRegistry { registry: crate::middleware::domain::skills::parser::SkillRegistry },
}

impl InboundMessage {
    /// Apply payload size limits to this message, truncating if necessary.
    /// Returns the (possibly truncated) message and whether truncation occurred.
    pub fn enforce_size_limit(mut self) -> (Self, bool) {
        let mut truncated = false;
        match &mut self {
            InboundMessage::UserMessage(text) => {
                if text.len() > MAX_INBOUND_PAYLOAD_SIZE {
                    tracing::warn!(
                        original_len = text.len(),
                        max = MAX_INBOUND_PAYLOAD_SIZE,
                        "Truncating oversized inbound UserMessage"
                    );
                    *text = truncate_to_bytes(text, MAX_INBOUND_PAYLOAD_SIZE);
                    truncated = true;
                }
            }
            InboundMessage::SystemNotification {
                notification_type,
                data,
            } => {
                let data_str = data.to_string();
                let header_overhead = notification_type.len() + "[system:] ".len();
                let effective_limit = MAX_INBOUND_PAYLOAD_SIZE.saturating_sub(header_overhead);
                if data_str.len() > effective_limit {
                    tracing::warn!(
                        original_len = data_str.len(),
                        max = effective_limit,
                        notification_type = %notification_type,
                        "Truncating oversized inbound SystemNotification data"
                    );
                    *data = truncate_json_to_bytes(data, effective_limit);
                    truncated = true;
                }
            }
            InboundMessage::IntentMessage(env) => {
                let params_str = env.params.to_string();
                let header_overhead = env.from.len() + env.action.len() + "[intent::] ".len();
                let effective_limit = MAX_INBOUND_PAYLOAD_SIZE.saturating_sub(header_overhead);
                if params_str.len() > effective_limit {
                    tracing::warn!(
                        original_len = params_str.len(),
                        max = effective_limit,
                        from = %env.from,
                        action = %env.action,
                        "Truncating oversized inbound IntentMessage params"
                    );
                    env.params = truncate_json_to_bytes(&env.params, effective_limit);
                    truncated = true;
                }
            }
            InboundMessage::SteerChat(_) => {
                // A chat message is bounded by the same chat write path as the
                // one that opens a turn (`SessionMessage::ChatMessage`): the
                // transcript row keeps the full text, so truncating the copy
                // the model sees would only make the two disagree.
            }
            InboundMessage::Stop { .. } => {
                // Stop messages don't need size limits
            }
            InboundMessage::ContinueExecution { .. } => {
                // Continue messages don't need size limits
            }
            InboundMessage::ApprovalDecision { .. } => {
                // Approval decisions don't need size limits
            }
            InboundMessage::RetryTurn { .. } => {
                // A control command carries no payload to bound.
            }
            InboundMessage::QuestionAnswer { answer, .. } => {
                if answer.len() > MAX_INBOUND_PAYLOAD_SIZE {
                    tracing::warn!(
                        original_len = answer.len(),
                        max = MAX_INBOUND_PAYLOAD_SIZE,
                        "Truncating oversized inbound QuestionAnswer"
                    );
                    *answer = truncate_to_bytes(answer, MAX_INBOUND_PAYLOAD_SIZE);
                    truncated = true;
                }
            }
            InboundMessage::UserOperation(_) => {
                // UserOperation variants don't need size limits
            }
            // ADR-034 §8 Phase 1C placeholder: new control commands.
            // Phase 2 will route these through AgentLoop. For now,
            // they don't carry user-supplied bytes, so no size limit.
            InboundMessage::CompressAction { .. } => {}
            InboundMessage::ChatMessage { .. } => {}
            InboundMessage::UpdateBuiltinTools { .. } => {}
            InboundMessage::UpdateSystemPrompt { system_prompt } => {
                if system_prompt.len() > MAX_INBOUND_PAYLOAD_SIZE {
                    tracing::warn!(
                        original_len = system_prompt.len(),
                        max = MAX_INBOUND_PAYLOAD_SIZE,
                        "Truncating oversized inbound UpdateSystemPrompt"
                    );
                    *system_prompt = truncate_to_bytes(system_prompt, MAX_INBOUND_PAYLOAD_SIZE);
                    truncated = true;
                }
            }
            InboundMessage::UpdateSkillRegistry { .. } => {}
            InboundMessage::UpdateSkillInstructions { instructions } => {
                if let Some(s) = instructions.as_ref()
                    && s.len() > MAX_INBOUND_PAYLOAD_SIZE
                {
                    tracing::warn!(
                        original_len = s.len(),
                        max = MAX_INBOUND_PAYLOAD_SIZE,
                        "Truncating oversized inbound UpdateSkillInstructions"
                    );
                    *instructions = Some(truncate_to_bytes(s, MAX_INBOUND_PAYLOAD_SIZE));
                    truncated = true;
                }
            }
        }
        (self, truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_inbound_message_serde_roundtrip() {
        let msg = InboundMessage::IntentMessage(Box::new(IntentEnvelope {
            from: "com.test.agent".to_string(),
            action: "update_identity".to_string(),
            params: serde_json::json!({"key": "value"}),
            message_id: "m-1".to_string(),
            conversation_id: String::new(),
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
        }));
        let json = serde_json::to_string(&msg).unwrap();
        let decoded: InboundMessage = serde_json::from_str(&json).unwrap();
        if let InboundMessage::IntentMessage(env) = decoded {
            assert_eq!(env.from, "com.test.agent");
            assert_eq!(env.action, "update_identity");
            assert_eq!(env.params["key"], "value");
        } else {
            panic!("Expected IntentMessage");
        }
    }

    #[test]
    fn test_truncate_to_bytes_ascii() {
        let s = "Hello, world!";
        assert_eq!(truncate_to_bytes(s, 100), s);
        assert_eq!(truncate_to_bytes(s, 5), "Hello");
    }

    #[test]
    fn test_truncate_to_bytes_utf8_multibyte() {
        // "你好世界" — each CJK char is 3 bytes
        let s = "你好世界";
        assert_eq!(s.len(), 12); // 4 chars * 3 bytes
        // Truncate to 8 bytes — should land on char boundary (2 chars * 3 = 6 bytes)
        let result = truncate_to_bytes(s, 8);
        assert_eq!(result, "你好");
        // Truncate at exact char boundary
        let result = truncate_to_bytes(s, 6);
        assert_eq!(result, "你好");
        // Truncate at 7 bytes — should fall back to 6 (end of second char)
        let result = truncate_to_bytes(s, 7);
        assert_eq!(result, "你好");
    }

    #[test]
    fn test_truncate_to_bytes_emoji() {
        // "🎉🎊" — emoji are 4 bytes each in UTF-8
        let s = "🎉🎊";
        assert_eq!(s.len(), 8);
        // Truncate to 5 bytes — should fall back to 4 (first emoji only)
        let result = truncate_to_bytes(s, 5);
        assert_eq!(result, "🎉");
    }

    #[test]
    fn test_enforce_size_limit_small_message() {
        let msg = InboundMessage::UserMessage("Hello".to_string());
        let (msg, truncated) = msg.enforce_size_limit();
        assert!(!truncated);
        if let InboundMessage::UserMessage(text) = msg {
            assert_eq!(text, "Hello");
        } else {
            panic!("Expected UserMessage");
        }
    }

    #[test]
    fn test_enforce_size_limit_oversized_user_message() {
        let long_text = "A".repeat(MAX_INBOUND_PAYLOAD_SIZE + 1000);
        let msg = InboundMessage::UserMessage(long_text.clone());
        let (msg, truncated) = msg.enforce_size_limit();
        assert!(truncated);
        if let InboundMessage::UserMessage(text) = msg {
            assert!(text.len() <= MAX_INBOUND_PAYLOAD_SIZE);
            assert!(text.starts_with('A'));
        } else {
            panic!("Expected UserMessage");
        }
    }

    #[test]
    fn test_enforce_size_limit_utf8_safe_truncation() {
        // Create a string with multi-byte chars that exceeds the limit
        let long_text = "你好".repeat(2000); // Each 你好 is 6 bytes, total > 4096
        let msg = InboundMessage::UserMessage(long_text.clone());
        let (msg, truncated) = msg.enforce_size_limit();
        assert!(truncated);
        if let InboundMessage::UserMessage(text) = msg {
            // Verify the truncated string is valid UTF-8
            assert!(text.len() <= MAX_INBOUND_PAYLOAD_SIZE);
            assert!(std::str::from_utf8(text.as_bytes()).is_ok());
        } else {
            panic!("Expected UserMessage");
        }
    }

    #[test]
    fn test_enforce_size_limit_system_notification() {
        let big_data = serde_json::json!({"key": "A".repeat(MAX_INBOUND_PAYLOAD_SIZE + 500)});
        let msg = InboundMessage::SystemNotification {
            notification_type: "test".to_string(),
            data: big_data,
        };
        let (msg, truncated) = msg.enforce_size_limit();
        assert!(truncated);
        if let InboundMessage::SystemNotification { data, .. } = msg {
            // Data should have been truncated
            assert!(data.to_string().len() <= MAX_INBOUND_PAYLOAD_SIZE);
        } else {
            panic!("Expected SystemNotification");
        }
    }

    #[test]
    fn test_enforce_size_limit_intent_message() {
        let big_params = serde_json::json!({"data": "B".repeat(MAX_INBOUND_PAYLOAD_SIZE + 500)});
        let msg = InboundMessage::IntentMessage(Box::new(IntentEnvelope {
            from: "com.test.agent".to_string(),
            action: "ping".to_string(),
            params: big_params,
            message_id: String::new(),
            conversation_id: String::new(),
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
        }));
        let (msg, truncated) = msg.enforce_size_limit();
        assert!(truncated);
        if let InboundMessage::IntentMessage(env) = msg {
            assert!(env.params.to_string().len() <= MAX_INBOUND_PAYLOAD_SIZE);
        } else {
            panic!("Expected IntentMessage");
        }
    }
}
