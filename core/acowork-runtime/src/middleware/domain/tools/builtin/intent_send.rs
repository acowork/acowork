//! Intent send tool — deliver an Intent to another Agent.
//!
//! **Routing is a runtime concern, not an LLM parameter.** The model names
//! a destination (or, on the chat host, names none); this tool picks the
//! transport from the caller's environment:
//!
//! - **chat → execute** (ADR-135 D21 R4): `ChatExecuteLink` is set → the
//!   LLM schema hides `target` and the runtime injects the in-process
//!   execute path. A chat host's synthetic instance id is never a Gateway
//!   sender, so this path must not fall through to HTTP.
//! - **execute → subagent**: destination is a specialist name (`name` or
//!   legacy `subagent:name`) → in-process sync via `SubagentHostManager`.
//! - **execute → execute** (cross-bot): destination is an instance UUID →
//!   `POST /api/intents` (Gateway wake/deliver, D1–D8).
//!
//! Gateway delivery (intent-delivery-tech-debt-plan D1/D3/D6):
//!
//! - verifies the sender identity against the session (D4 — the node
//!   token this call carries ties it to the machine hosting the sender),
//! - checks both manifests' `intent:send` / `intent:receive`
//!   declarations (D8),
//! - wake-then-delivers an offline target through its hosting node and
//!   waits for the retained AgentStatus flip (D1/D2),
//! - records the delivery fact in the mailbox and returns the real
//!   outcome (D3).
//!
//! Delivery is synchronous by design: the tool result says *delivered*
//! or *failed with a reason* — there is no fire-and-forget mode to
//! promise (the old `async` parameter was a lie and is gone, D6).
//! "Delivered" means the target Runtime accepted the Intent; the
//! target's *answer* comes back later through the conversation channel
//! (design doc 27), not as this call's return value. For in-process
//! subagent calls the reply *is* this tool result (ADR-135 D7/D8).

use acowork_core::agent_instance_id::AgentInstanceId;
use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

/// Gateway HTTP delivery endpoint config for the tool.
#[derive(Clone)]
pub struct IntentSendConfig {
    /// This agent's INSTANCE identity (UUID v4) — the `sender` the
    /// Gateway verifies against the caller's session (D4).
    pub instance_id: String,
    /// Gateway HTTP host (same source as the global-resources pull).
    pub gateway_host: String,
    /// ADR-134: local Gateway HTTP bridge base injected by the Node in relay
    /// tunnel mode; `None` keeps the direct `http://{gateway_host}:{port}`
    /// URLs.
    pub gateway_http_base: Option<String>,
    /// Node token presented as `X-ACowork-Node-Token` (machine
    /// identity; empty = unenrolled local mode).
    pub node_token: String,
    /// ADR-135: optional in-package subagent catalog appended to the
    /// tool description (same source as the system-prompt block). `None`
    /// when `[subagents] enabled` is false.
    pub subagents_catalog: Option<String>,
    /// ADR-135 P2: late-bound in-process host manager. `None` when
    /// `[subagents]` is disabled. Child hosts do not register this tool
    /// at all (D6) — only the primary agent may intent-talk.
    pub subagent_host: Option<
        std::sync::Arc<
            tokio::sync::Mutex<crate::middleware::domain::package::subagent_host::SubagentHostManager>,
        >,
    >,
    /// ADR-135 D20 R4: set on the chat host only. Holding it means this
    /// tool's only destination is this bot's execute agent — the runtime
    /// injects that route; the LLM schema does not expose `target`.
    pub chat_execute: Option<ChatExecuteLink>,
}

/// ADR-135 D20 R4: the chat host's injected intent destination.
#[derive(Clone)]
pub struct ChatExecuteLink {
    /// Parent (execute) session manager — late-bound by the runtime at boot.
    pub parent_sessions: crate::adapter::http::server::SharedSessionManagerSlot,
    /// Per chat-host session: where this turn's answers project into the
    /// user-service chat log (written by `SubagentHostManager` when a chat
    /// turn starts). Not an execute-session router — continuation is the
    /// LLM's `conversation_id` parameter.
    pub coords: std::sync::Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, ChatLogProjection>>,
    >,
    /// The bot's instance identity — the `from` on the execute turn.
    pub instance_id: String,
    /// Back-reference to the host manager for the return trip (§9.10 R2 #5:
    /// the result reaches the chat session, whose answer becomes the group's
    /// result row). `Weak` — the tool never keeps its own manager alive.
    pub host: std::sync::Weak<
        tokio::sync::Mutex<crate::middleware::domain::package::subagent_host::SubagentHostManager>,
    >,
}

/// A host `topic({action:"invite"})` that must wait until this turn's
/// `agent_message` lands (ADR-138 D8). Tools run mid-turn; the durable row
/// is appended only after the turn finishes.
#[derive(Clone, Debug)]
pub struct PendingTopicInvite {
    /// `topic_no` or `panel_root`, as the tool received it.
    pub topic: String,
    pub participants: Vec<String>,
    /// The answer row id minted before the turn started — becomes `host_row`.
    pub host_row: String,
}

/// A host `topic({action:"conclude"})` deferred until this turn's answer
/// row is durable — then Gateway stamps `panel_close` on that row.
#[derive(Clone, Debug)]
pub struct PendingTopicConclude {
    pub topic: String,
    pub host_row: String,
}

/// Where one chat-host turn projects its answers into the user-service chat
/// log (private or group). Chat sessions are ordinary agent sessions; this
/// object is only the write-back coordinate for that projection.
#[derive(Clone)]
pub struct ChatLogProjection {
    pub chat_session_id: String,
    pub to: String,
    /// The chat row the human's message opened — the row both answers hang
    /// under (`in_reply_to`).
    pub chat_row_id: String,
    /// Set when this turn successfully delegated to execute — used only to
    /// decide whether a blank chat reply still owes the group a receipt row.
    pub delegated: bool,
    /// Message id of the `agent_message` this turn will append. Known before
    /// tools run so `topic` invite can bind to it and flush after append.
    pub answer_row_id: String,
    /// Invites queued by the `topic` tool during this turn.
    pub pending_invites: std::sync::Arc<tokio::sync::Mutex<Vec<PendingTopicInvite>>>,
    /// At most one conclude for this turn's answer row.
    pub pending_conclude: std::sync::Arc<tokio::sync::Mutex<Option<PendingTopicConclude>>>,
}

impl Default for ChatLogProjection {
    fn default() -> Self {
        Self {
            chat_session_id: String::new(),
            to: String::new(),
            chat_row_id: String::new(),
            delegated: false,
            answer_row_id: String::new(),
            pending_invites: std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new())),
            pending_conclude: std::sync::Arc::new(tokio::sync::Mutex::new(None)),
        }
    }
}

/// ADR-135 §9.10: the surface of a chat-delegated execute turn.
///
/// Empty chat coordinates (it writes no group row — the chat answers for it)
/// and `has_human = Some(false)`: **a delegated turn talks to the chat session
/// through its intent answer and nothing else.** That one flag hides
/// `ask_user_question` from the tool list, rejects a hallucinated call, and
/// auto-rejects a tool approval instead of waiting — nothing can park this
/// turn, so the chat session can never stall on an answer that will not come.
fn delegated_execute_surface(
    message_id: &str,
    panel_root: Option<&str>,
) -> crate::middleware::domain::agent::intent_turn::TurnSurface {
    crate::middleware::domain::agent::intent_turn::TurnSurface {
        // ADR-138 §7.1: the topic rides the turn too, not only the session
        // stamp. A run continued with `Target::Existing` keeps the stamp it
        // was created with (possibly none — write-once, by design), so this
        // is what scopes `chat_history_read` to the topic on that turn.
        panel_root: panel_root
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_string),
        ..crate::middleware::domain::agent::intent_turn::TurnSurface::new(
            String::new(),
            message_id,
            "",
            Some(false),
        )
    }
}

impl std::fmt::Debug for IntentSendConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IntentSendConfig")
            .field("instance_id", &self.instance_id)
            .field("gateway_host", &self.gateway_host)
            .field("gateway_http_base", &self.gateway_http_base)
            .field("node_token_set", &(!self.node_token.is_empty()))
            .field("subagents_catalog", &self.subagents_catalog.is_some())
            .field("subagent_host", &self.subagent_host.is_some())
            .field("chat_execute", &self.chat_execute.is_some())
            .finish()
    }
}

pub struct IntentSendTool {
    config: IntentSendConfig,
    client: reqwest::Client,
}

impl IntentSendTool {
    pub fn new(config: IntentSendConfig) -> Self {
        Self {
            config,
            // Timeout: delivery waits for a cold-start wake (up to the
            // Gateway's INTENT_DEFAULT) plus slack; the Gateway owns the
            // real deadline, the client must not cut it short first.
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(90))
                .build()
                .expect("reqwest client build"),
        }
    }

    fn spec_value(&self) -> ToolSpec {
        // Chat host (D21 R4): destination is fixed — do not expose `target`.
        if self.config.chat_execute.is_some() {
            return ToolSpec {
                name: "intent_send".to_string(),
                description: String::from(
                    "Delegate work to this bot's execute agent. The runtime \
                     routes the call in-process; do not name a target, instance \
                     UUID, or other bot. Returns a receipt \
                     `{delivery, session_id, conversation_id, round_id}` — the \
                     execute answer comes back later on this chat session, not \
                     in this result. Pass a prior receipt's `conversation_id` \
                     (same value as `session_id`) only to continue that \
                     session's task; omit it for new work.",
                ),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "description": "Intent action name for the execute agent (e.g. 'implement', 'investigate', 'fix')"
                        },
                        "params": {
                            "type": "object",
                            "description": "Intent payload (key-value data for the execute agent)"
                        },
                        "attachments": {
                            "type": "array",
                            "items": {"type": "string"},
                            "description": "Optional workspace file paths to send WITH the intent (ADR-122). Absolute paths, or paths relative to your workspace."
                        },
                        "session_config": {
                            "type": "object",
                            "description": "Optional initial-config suggestion for the execute session, e.g. {\"model\": \"...\", \"provider\": \"...\"}. Only a suggestion; omit unless you have a concrete reason."
                        },
                        "conversation_id": {
                            "type": "string",
                            "description": "Execute session to continue. Omit for new work — that opens a new session. Pass a prior receipt's `conversation_id` (or `session_id`) only to continue that session's own task, never for a different task. The runtime keeps no sticky execute session; the choice is yours."
                        }
                    },
                    "required": ["action"]
                }),
            };
        }

        // Execute (and any non-chat host that still registers this tool):
        // LLM names the destination; runtime picks in-process vs Gateway.
        let mut description = String::from(
            "Send an Intent to another agent. Name the destination only — \
             the runtime chooses how to deliver. An in-package specialist \
             returns its reply in this tool result; another bot instance \
             is delivered remotely and answers later as a new turn. Both \
             agents must declare matching intent:send / intent:receive \
             permissions for cross-bot delivery.",
        );
        if let Some(catalog) = &self.config.subagents_catalog {
            description.push_str(catalog);
        }
        let target_description = if self.config.subagents_catalog.is_some() {
            "Destination: an in-package specialist name listed in this tool's \
             description, or another agent's INSTANCE identity (UUID v4). \
             Package `agent_id` does NOT address a runtime (ADR-073). The \
             runtime delivers specialists in-process and instance UUIDs \
             remotely — do not encode a transport in this field."
        } else {
            "Destination agent INSTANCE identity (UUID v4, generated at \
             install time). Look it up via the agent list — the package \
             `agent_id` (e.g. 'com.example.calendar') does NOT address a \
             runtime on the wire (ADR-073)."
        };
        ToolSpec {
            name: "intent_send".to_string(),
            description,
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": target_description
                    },
                    "action": {
                        "type": "string",
                        "description": "Intent action name (e.g. 'schedule', 'query', 'notify')"
                    },
                    "params": {
                        "type": "object",
                        "description": "Intent payload (key-value data for the target Agent)"
                    },
                    "attachments": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Optional workspace file paths to send WITH the intent (ADR-122). Each is uploaded to the platform's transfer area first and referenced by id; the receiver pulls the bytes into its own workspace before its turn starts. Absolute paths, or paths relative to your workspace."
                    },
                    "repo": {
                        "type": "string",
                        "description": "Optional git URL of a repository the task is about (design doc 27 §4.5.1). Format-checked by the Gateway; the target works only inside its own authorized directories."
                    },
                    "session_config": {
                        "type": "object",
                        "description": "Optional initial-config suggestion for the target's execution session, e.g. {\"model\": \"...\", \"provider\": \"...\"} (design doc 27 §4.5). Only a suggestion: the target applies it only when creating a new session and only within its own allowed model set; fields you omit use the target's defaults. Omit unless you have a concrete reason."
                    },
                    "conversation_id": {
                        "type": "string",
                        "description": "Optional conversation coordinate. Omit on the FIRST request (the Gateway assigns one and returns it below); pass the value from the returned message/turn metadata on every FOLLOW-UP in the same conversation, so the target answers in the same execution session and the per-conversation request budget is enforced."
                    }
                },
                "required": ["target", "action"]
            }),
        }
    }

    /// ADR-135 D7/D8: in-process specialist dispatch (execute → subagent).
    async fn dispatch_subagent(
        &self,
        name: &str,
        action: &str,
        params: &Value,
        ctx: &ToolContext,
    ) -> ToolResult {
        let Some(host) = self.config.subagent_host.clone() else {
            return Self::fail(format!(
                "Target '{name}' names an in-package subagent, but \
                 `[subagents]` is not enabled for this agent (ADR-135)."
            ));
        };
        if name.is_empty() {
            return Self::fail(
                "Specialist destination is missing the name \
                 (expected a catalog name, or legacy `subagent:<name>`).",
            );
        }
        // D7: attachments are Gateway-path only for now — fail loudly
        // rather than silently dropping files on the in-process route.
        if params
            .get("attachments")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
        {
            return Self::fail(
                "Attachments are not supported on in-process subagent \
                 targets yet (ADR-135 D7). Remove attachments or send to \
                 another agent instance.",
            );
        }
        let intent_params = params
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let conversation_id = params
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
        // Release the host-manager mutex while waiting so D12 U4 card
        // write-back (and reclaim) are not blocked for the whole turn.
        let turn = {
            let mut guard = host.lock().await;
            match guard
                .start_dispatch(
                    crate::middleware::domain::package::subagent_host::SubagentDispatchRequest {
                        name: name.to_string(),
                        action: action.to_string(),
                        params: intent_params,
                        conversation_id,
                        parent_session_id: ctx.session_id.clone(),
                    },
                )
                .await
            {
                Ok(t) => t,
                Err(e) => return Self::fail(e),
            }
        };
        let mut turn = turn;
        let wait =
            crate::middleware::domain::package::subagent_host::wait_for_subagent_turn(&mut turn)
                .await;
        let outcome = {
            let mut guard = host.lock().await;
            guard.finish_dispatch(turn, wait).await
        };
        match outcome {
            Ok(r) => ToolResult {
                content_parts: None,
                ok: true,
                content: r.content,
                error: None,
                token_usage: None,
            },
            Err(e) => Self::fail(e),
        }
    }

    /// ADR-135 D20/D22: hand the work to this bot's execute agent, in-process,
    /// and answer the caller with a receipt. The execute turn writes its own
    /// answer into the group log (its `TurnSurface` names that row), so the
    /// chat agent does not relay it a second time — a delegation is fire and
    /// forget, and the caller gets back a receipt, never a result.
    async fn delegate_to_execute(
        &self,
        link: ChatExecuteLink,
        action: &str,
        params: &Value,
        ctx: &ToolContext,
    ) -> ToolResult {
        use crate::middleware::domain::agent::session::intent_routing::Target;
        use crate::middleware::domain::agent::session::SessionMessage;

        let Some(projection) = link
            .coords
            .read()
            .await
            .get(ctx.session_id.as_deref().unwrap_or_default())
            .cloned()
        else {
            return Self::fail(
                "This chat turn has no chat-log projection yet (ADR-135 R4); \
                 nothing to delegate to.",
            );
        };
        let Some(parent) = link.parent_sessions.read().await.clone() else {
            return Self::fail("The execute agent's session manager is not ready yet.");
        };
        let message_id = uuid::Uuid::new_v4().to_string();
        // Same dual text as Gateway bot↔bot (design 27 §5.4.5 / ADR-102):
        // `content` is the machine envelope the model reads; `display` is the
        // Markdown projection + foldable source the human surfaces paint.
        // `kind: "chat"` still labels the SessionMessage origin, but the
        // envelope/display renderers take AgentRequest ("request") so
        // `render_envelope` stays on (wire `user_message` is the human Chat
        // origin — a bare `"chat"` already parses as AgentRequest, and we
        // spell `request` here so the stored display.origin matches bot↔bot).
        let intent_params = params
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let content = crate::middleware::domain::agent::intent_turn::render_intent_message(
            &link.instance_id,
            action,
            &intent_params,
            &message_id,
            "",
            &projection.chat_session_id,
            "",
            "request",
            "",
            "",
        );
        let display = crate::middleware::domain::agent::intent_turn::render_intent_display(
            "request",
            action,
            &intent_params,
        );

        // Continuation is the LLM's choice: pass a prior receipt's
        // conversation_id/session_id, or omit to open a new execute session.
        // The projection object never remembers an execute session.
        let continue_sid = params
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let target = match continue_sid {
            Some(sid) => Target::Existing(sid),
            None => Target::New,
        };
        // ADR-138 §7.1: a delegated execute session started for a group
        // discussion topic inherits that topic, so two topics of one group keep
        // their runs apart.
        //
        // The topic is read from the **turn**, never from the model's own
        // `params`: the host prompt never asked for it, so a model-supplied
        // value is a stamp that is missing whenever the model forgets — and a
        // missing stamp is exactly the leak this field exists to close (the
        // delegated run would read the whole group log, every topic in it).
        let panel_root = ctx.panel_root.clone();
        let mut sm = parent.lock().await;
        let (session_id, opened_new) = match sm
            .chat_dispatch(
                &projection.chat_session_id,
                target,
                None,
                Some(&projection.to),
                panel_root.as_deref(),
            )
            .await
        {
            Ok(v) => v,
            Err(e) => return Self::fail(format!("execute session unavailable: {e}")),
        };
        // §9.10 R1 #4 / R2 #1/#6: the execute turn writes no row of its own and
        // never asks a human — see `delegated_execute_surface`.
        let surface = delegated_execute_surface(&message_id, panel_root.as_deref());
        let message = SessionMessage::Intent {
            content,
            message_id: message_id.clone(),
            surface,
            from: link.instance_id.clone(),
            action: action.to_string(),
            repo: String::new(),
            kind: "chat".into(),
            chat_attachment_ids: Vec::new(),
            transfer_attachments: Vec::new(),
            attached_items: Vec::new(),
            in_reply_to: String::new(),
            chat_row_id: String::new(),
            assignment_brief: String::new(),
            task_id: String::new(),
            opened_new: Some(opened_new),
            context_refs: Vec::new(),
            display,
        };
        let delivery = crate::middleware::domain::agent::session::RoutedIntent::NextTurn;
        // §9.10 R2 #5: the relay's progress baseline is sampled **before** the
        // turn is dispatched — a turn answered fast enough would otherwise be
        // over before the relay looked, and the probe would wait for a growth
        // that can no longer happen.
        let baseline = crate::middleware::domain::package::subagent_host::assistant_fingerprint_locked(
            &sm,
            &session_id,
        );
        if let Err(e) = sm.send_routed_intent(&session_id, message, delivery) {
            return Self::fail(format!("execute dispatch failed: {e}"));
        }
        drop(sm);
        // Mark this chat turn as having delegated — receipt-row duty only.
        if let Some(p) = link
            .coords
            .write()
            .await
            .get_mut(ctx.session_id.as_deref().unwrap_or_default())
        {
            p.delegated = true;
        }
        // §9.10 R2 #5: watch the execute turn and bring its answer back to the
        // chat session — that session's answer is the group's result row.
        // The execute session id is this dispatch's return value, captured for
        // the relay only — not stored as sticky routing state.
        if let Some(mgr) = link.host.upgrade() {
            let parent_sessions = link.parent_sessions.clone();
            let chat_host_session_id = ctx.session_id.clone().unwrap_or_default();
            let execute_session_id = session_id.clone();
            tokio::spawn(async move {
                crate::middleware::domain::package::subagent_host::relay_execute_result(
                    mgr,
                    parent_sessions,
                    chat_host_session_id,
                    projection,
                    execute_session_id,
                    baseline,
                )
                .await;
            });
        }
        let round_id = crate::middleware::domain::conversation::rounds::mint_round_id(&message_id);
        ToolResult {
            content_parts: None,
            ok: true,
            content: serde_json::json!({
                "delivery": "in-process/async",
                "session_id": &session_id,
                // Same value as session_id so follow-ups can pass either field
                // from this receipt as conversation_id.
                "conversation_id": &session_id,
                "round_id": round_id,
            })
            .to_string(),
            error: None,
            token_usage: None,
        }
    }

    /// Put one file into the platform's transfer area and return its id
    /// (ADR-122 §3 + §4.3).
    ///
    /// Two passes over the file on purpose: `create` needs the digest up
    /// front, and the digest has to be computed by streaming — reading a whole
    /// attachment into memory to hash it is exactly the failure mode the
    /// chunked route exists to avoid. The second pass streams the chunks.
    async fn upload_transfer(&self, path: &str, work_dir: &str) -> Result<String, String> {
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncReadExt;

        let resolved = {
            let p = std::path::Path::new(path);
            if p.is_absolute() || work_dir.is_empty() {
                p.to_path_buf()
            } else {
                std::path::Path::new(work_dir).join(p)
            }
        };
        let file = tokio::fs::File::open(&resolved)
            .await
            .map_err(|e| format!("{}: {e}", resolved.display()))?;
        let size = file
            .metadata()
            .await
            .map_err(|e| format!("{}: {e}", resolved.display()))?
            .len();
        if size == 0 {
            return Err("file is empty".to_string());
        }
        let name = resolved
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "attachment".to_string());

        // Pass 1: streamed digest.
        let mut reader = file;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; acowork_core::upload::CHUNK_BYTES as usize];
        loop {
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|e| format!("read {}: {e}", resolved.display()))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let sha256 = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();

        let base = crate::model::config::gateway_http_url(
            Some(&self.config.gateway_host),
            self.config.gateway_http_base.as_deref(),
            "/api/transfers/uploads",
        );
        let sender = &self.config.instance_id;

        // Reserve an id.
        let mut req = self
            .client
            .post(format!("{base}?sender={sender}"))
            .json(&serde_json::json!({ "name": name, "size": size, "sha256": sha256 }));
        if !self.config.node_token.is_empty() {
            req = req.header(acowork_core::auth::NODE_TOKEN_HEADER, &self.config.node_token);
        }
        let created = req.send().await.map_err(|e| format!("create: {e}"))?;
        if !created.status().is_success() {
            return Err(format!(
                "create refused ({}): {}",
                created.status(),
                created.text().await.unwrap_or_default()
            ));
        }
        let upload_id = created
            .json::<Value>()
            .await
            .ok()
            .and_then(|v| v.get("uploadId").and_then(|i| i.as_str()).map(str::to_string))
            .ok_or_else(|| "create answered no uploadId".to_string())?;

        // Pass 2: the chunks, in order — a resume here would need a HEAD, and
        // a fresh id has nothing to resume.
        let mut reader = tokio::fs::File::open(&resolved)
            .await
            .map_err(|e| format!("{}: {e}", resolved.display()))?;
        let mut offset: u64 = 0;
        loop {
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|e| format!("read {}: {e}", resolved.display()))?;
            if n == 0 {
                break;
            }
            let mut req = self
                .client
                .put(format!("{base}/{upload_id}/{offset}?sender={sender}"))
                .body(buf[..n].to_vec());
            if !self.config.node_token.is_empty() {
                req = req.header(acowork_core::auth::NODE_TOKEN_HEADER, &self.config.node_token);
            }
            let sent = req.send().await.map_err(|e| format!("chunk {offset}: {e}"))?;
            if !sent.status().is_success() {
                return Err(format!("chunk {offset} refused ({})", sent.status()));
            }
            offset += n as u64;
        }

        // Land it. The mime is what the receiving side types the file with;
        // an unknown extension stays octet-stream and the name carries the
        // meaning.
        let mime = mime_for(&name);
        let mut req = self.client.post(format!(
            "{base}/{upload_id}/complete?sender={sender}&mime={mime}"
        ));
        if !self.config.node_token.is_empty() {
            req = req.header(acowork_core::auth::NODE_TOKEN_HEADER, &self.config.node_token);
        }
        let landed = req.send().await.map_err(|e| format!("complete: {e}"))?;
        if !landed.status().is_success() {
            return Err(format!(
                "complete refused ({}): {}",
                landed.status(),
                landed.text().await.unwrap_or_default()
            ));
        }
        Ok(upload_id)
    }

    fn fail(content: impl Into<String>) -> ToolResult {
        ToolResult {
            content_parts: None,
            ok: false,
            content: String::new(),
            error: Some(content.into()),
            token_usage: None,
        }
    }
}

#[async_trait]
impl Tool for IntentSendTool {
    fn spec(&self) -> ToolSpec {
        self.spec_value()
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> acowork_core::error::Result<ToolResult> {
        // Routed through execute_with_context (needs the session id).
        Ok(Self::fail(
            "intent_send must be dispatched via execute_with_context (no session context reached the tool)",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let action = match params.get("action").and_then(|v| v.as_str()) {
            Some(a) if !a.trim().is_empty() => a.trim().to_string(),
            _ => return Ok(Self::fail("Missing required parameter 'action'")),
        };

        // ADR-135 D21 R4: chat → execute is environment-injected. Any
        // LLM-supplied `target` is ignored so a UUID cannot fall through
        // to Gateway with this host's synthetic sender id.
        if let Some(link) = self.config.chat_execute.clone() {
            return Ok(self.delegate_to_execute(link, &action, &params, ctx).await);
        }

        let target = match params.get("target").and_then(|v| v.as_str()) {
            Some(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => return Ok(Self::fail("Missing required parameter 'target'")),
        };

        // Legacy alias: only the chat host may use it, and that host no
        // longer exposes `target` — refuse so execute never treats it as
        // a destination.
        if target == "execute" {
            return Ok(Self::fail(
                "Target 'execute' is only available to the chat agent (ADR-135 R4).",
            ));
        }

        // Execute → subagent: destination is a specialist name. Accept
        // bare names and the legacy `subagent:` prefix; transport is
        // always in-process when this branch matches.
        if let Some(name) = specialist_destination(&target) {
            return Ok(self.dispatch_subagent(name, &action, &params, ctx).await);
        }

        // Execute → execute (cross-bot): destination is an instance UUID;
        // runtime delivers via Gateway. ADR-073: package `agent_id` is not
        // a wire address.
        if AgentInstanceId::from_string(target.clone()).is_err() {
            return Ok(Self::fail(format!(
                "Invalid target '{target}'. Must be another agent's INSTANCE UUID \
                 (ADR-073) or an in-package specialist name — find instance ids in \
                 the agent list; the package `agent_id` is display-only."
            )));
        }

        let intent_params = params
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let repo = params.get("repo").and_then(|v| v.as_str()).map(String::from);
        // Design 27 §4: optional session-config suggestion — forwarded
        // verbatim; shape-checked by the Gateway, clamped by the responder.
        let session_config = params.get("session_config").cloned();
        // Design 27 §6.2: the initiator reuses one conversation_id across
        // follow-ups; the Gateway assigns it when absent and reports it
        // back so the model can copy it into the next request.
        let conversation_id = params
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(String::from);

        // ADR-122 §4.3 D11: files ride the transfer area, not the envelope.
        // Upload before sending so a reference the receiver cannot fetch
        // never leaves this call: the Gateway validates ownership and grants
        // the target access, both of which need the bytes to be there.
        let attachment_ids = match params.get("attachments").and_then(|v| v.as_array()) {
            Some(list) => {
                let work_dir = ctx.work_dir.clone().unwrap_or_default();
                let mut ids = Vec::with_capacity(list.len());
                for entry in list {
                    let Some(path) = entry.as_str().map(str::trim).filter(|p| !p.is_empty()) else {
                        return Ok(Self::fail("attachments must be non-empty file paths"));
                    };
                    match self.upload_transfer(path, &work_dir).await {
                        Ok(id) => ids.push(serde_json::json!({ "id": id })),
                        Err(e) => return Ok(Self::fail(format!("attachment {path}: {e}"))),
                    }
                }
                ids
            }
            None => Vec::new(),
        };

        let url = crate::model::config::gateway_http_url(
            Some(&self.config.gateway_host),
            self.config.gateway_http_base.as_deref(),
            "/api/intents",
        );
        let body = serde_json::json!({
            "sender": self.config.instance_id,
            "sender_session_id": ctx.session_id,
            "target": target,
            "action": action,
            "params": intent_params,
            // ADR-122 D11: references only — the Gateway re-states the facts
            // from the transfer record, so nothing here is a claim.
            "attachments": attachment_ids,
            "repo": repo,
            "session_config": session_config,
            "conversation_id": conversation_id,
            // ADR-076 §决策 4 (rev.): forward this session's initiator as
            // the chain's originator. It is a human account id when a human
            // started the session and an agent instance id when another
            // agent did — the two are indistinguishable here (both UUID v4),
            // so the Gateway resolves it against the installed-agent table
            // and keeps it only when it names a human. That is what lets the
            // originating human stay aware of the agent-to-agent session
            // this call starts, even when they are not on either agent's
            // permission roster (a group-chat originator, a chain hop).
            "on_behalf_of": ctx.initiator,
            // ADR-076 §决策 4 (rev.) / design 27 §4.2.3: the chat surface
            // this execution is bound to, so a descendant intent's card /
            // delivery lands back on the human's original conversation
            // instead of a fresh agent-agent pair the human cannot see.
            // Empty when the session has no chat binding.
            "source_chat_session_id": ctx.chat_session_id,
        });

        let mut req = self.client.post(&url).json(&body);
        if !self.config.node_token.is_empty() {
            req = req.header(acowork_core::auth::NODE_TOKEN_HEADER, &self.config.node_token);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(Self::fail(format!(
                    "Intent delivery request to Gateway failed: {e}"
                )));
            }
        };

        let status = resp.status();
        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => {
                return Ok(Self::fail(format!(
                    "Intent delivery response is not JSON (HTTP {status}): {e}"
                )));
            }
        };
        // Gateway-level rejection (identity / permission / validation):
        // `ApiError` shape `{ "error": ..., "code": ... }` or the
        // `not_authorized` `{ "code": "not_authorized", "message": ... }`
        // variant.
        if !status.is_success() {
            let detail = body
                .get("message")
                .or_else(|| body.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("Gateway rejected the intent");
            return Ok(Self::fail(format!("Intent not accepted (HTTP {status}): {detail}")));
        }

        // D3: the response carries the real delivery outcome.
        let message_id = body
            .get("message_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let conversation_id = body
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match body.get("status").and_then(|v| v.as_str()) {
            Some("delivered") => Ok(ToolResult {
                content_parts: None,
                ok: true,
                content: format!(
                    "Intent delivered to '{target}' action='{action}' (message_id: {message_id}, conversation_id: {conversation_id}). \
                     The target accepted it; the reply arrives later automatically as a new turn in this session — do not poll. \
                     For a follow-up in the same conversation pass conversation_id: \"{conversation_id}\"."
                ),
                error: None,
                token_usage: None,
            }),
            _ => {
                let code = body
                    .get("error_code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("delivery_unavailable");
                let err = body
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown delivery failure");
                Ok(Self::fail(format!(
                    "Intent delivery failed ({code}): {err} (message_id: {message_id})"
                )))
            }
        }
    }
}

/// A small extension→mime map. Not a dependency: the transfer area needs a
/// type for `Content-Type` on the pull and nothing else, and every receiver
/// decides how to read a file by its own rules anyway.
/// Resolve an execute-side destination that names an in-package specialist.
///
/// Accepts bare addressing names and the legacy `subagent:<name>` prefix.
/// Instance UUIDs and package ids (dots) return `None` so the Gateway /
/// ADR-073 paths can handle them.
fn specialist_destination(target: &str) -> Option<&str> {
    // Reserved for the chat→execute inject path; never a specialist name.
    if target == "execute" {
        return None;
    }
    if let Some(raw) = target.strip_prefix("subagent:") {
        let name = raw.trim();
        return (!name.is_empty()).then_some(name);
    }
    is_specialist_address(target).then_some(target)
}

/// ADR-135 / install_subagent addressing: `a-z0-9_-`, length 1..=32.
fn is_specialist_address(name: &str) -> bool {
    let len = name.len();
    if !(1..=32).contains(&len) {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn mime_for(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        "csv" => "text/csv",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::tools::traits::ToolContext;

    fn test_tool() -> IntentSendTool {
        IntentSendTool::new(IntentSendConfig {
            instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
            gateway_host: "127.0.0.1".to_string(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        })
    }

    fn chat_link() -> ChatExecuteLink {
        ChatExecuteLink {
            parent_sessions: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
            coords: std::sync::Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            instance_id: "parent-instance".into(),
            host: std::sync::Weak::new(),
        }
    }

    #[test]
    fn test_intent_send_spec() {
        let spec = test_tool().spec();
        assert_eq!(spec.name, "intent_send");
        assert!(spec.input_schema["properties"]["target"].is_object());
        assert!(spec.input_schema["properties"]["action"].is_object());
        // D6: the fake `async` parameter is gone from the contract.
        assert!(spec.input_schema["properties"].get("async").is_none());
    }

    /// Chat host schema: destination is runtime-injected — `target` must not
    /// appear so the model cannot pick a Gateway UUID.
    #[test]
    fn chat_schema_hides_target() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "synthetic-chat-host".into(),
            gateway_host: "localhost.invalid.acowork.test".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: Some(chat_link()),
        });
        let spec = tool.spec();
        assert!(spec.input_schema["properties"].get("target").is_none());
        assert_eq!(spec.input_schema["required"], serde_json::json!(["action"]));
        assert!(spec.description.contains("execute agent"));
        assert!(
            spec.description.contains("conversation_id"),
            "receipt contract must teach follow-up conversation_id"
        );
        assert!(
            spec.input_schema["properties"]["conversation_id"]
                .get("description")
                .and_then(|d| d.as_str())
                .is_some_and(|d| d.contains("Omit for new work")),
            "conversation_id is the LLM's continue knob"
        );
    }

    /// Chat→execute continuation is the LLM's `conversation_id`, never a
    /// sticky field on the chat-log projection.
    #[tokio::test]
    async fn chat_delegate_routes_by_conversation_id_not_sticky_projection() {
        use crate::middleware::domain::agent::agent_core::AgentCore;
        use crate::middleware::domain::agent::session::{SessionManager, SessionManagerConfig};
        use crate::middleware::domain::tools::wrappers::WorkspaceResolver;
        use crate::model::config::RuntimeConfig;
        use std::sync::Arc;
        use uuid::Uuid;

        let work_dir =
            std::env::temp_dir().join(format!("acowork-chat-delegate-{}", Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&work_dir);
        let config = RuntimeConfig {
            work_dir: work_dir.to_string_lossy().to_string(),
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.chat_delegate"
            version = "1.0.0"
            name = "Test chat delegate"
            description = "LLM chooses execute session"
            author = "test"
            runtime_version = "0.1.0"
            [llm]
            provider = "mock"
            model = "test-model"
            "#,
        )
        .unwrap();
        let provider = Arc::new(acowork_core::providers::mock::MockProvider::single_text("ok"));
        let core = Arc::new(AgentCore::new(
            config,
            manifest,
            provider,
            Vec::<crate::middleware::domain::agent::agent_core::BuiltinToolEntry>::new(),
        ));
        let mut manager = SessionManager::new(core, SessionManagerConfig::default());
        manager.set_resolver(Arc::new(std::sync::RwLock::new(
            WorkspaceResolver::new_for_test(vec![]),
        )));
        let parent_sessions: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(Some(Arc::new(tokio::sync::Mutex::new(
                manager,
            )))));

        let chat_host_sid = "chat-host-session-1";
        let projections = Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::from([(
            chat_host_sid.to_string(),
            ChatLogProjection {
                chat_session_id: "cs-group-1".into(),
                to: "u-alice".into(),
                chat_row_id: "row-1".into(),
                ..Default::default()
            },
        )])));
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "synthetic-chat-host".into(),
            gateway_host: "localhost.invalid.acowork.test".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: Some(ChatExecuteLink {
                parent_sessions: Arc::clone(&parent_sessions),
                coords: Arc::clone(&projections),
                instance_id: "parent-instance".into(),
                host: std::sync::Weak::new(),
            }),
        });
        let ctx = ToolContext {
            session_id: Some(chat_host_sid.into()),
            // ADR-138 §7.1: the turn's own topic, from the delivery — the stamp
            // a delegated run inherits. The params below carry a different root
            // on purpose: the model is not the source of this fact.
            panel_root: Some("root-turn".into()),
            ..ToolContext::default()
        };

        let first = tool
            .execute_with_context(
                serde_json::json!({ "action": "develop", "params": { "brief": "one" } }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(first.ok, "first dispatch: {:?}", first.error);
        let first_body: serde_json::Value = serde_json::from_str(&first.content).unwrap();
        let sid1 = first_body["session_id"].as_str().unwrap().to_string();
        assert_eq!(
            first_body["conversation_id"].as_str(),
            Some(sid1.as_str()),
            "receipt echoes conversation_id == session_id"
        );
        assert!(
            projections.read().await[chat_host_sid].delegated,
            "successful dispatch marks this turn delegated"
        );

        // Same projection, no conversation_id → a new execute session (no sticky).
        let second = tool
            .execute_with_context(
                serde_json::json!({ "action": "develop", "params": { "brief": "two" } }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(second.ok, "second dispatch: {:?}", second.error);
        let second_body: serde_json::Value = serde_json::from_str(&second.content).unwrap();
        let sid2 = second_body["session_id"].as_str().unwrap().to_string();
        assert_ne!(
            sid1, sid2,
            "omitting conversation_id must not reuse a sticky execute session"
        );

        // ADR-138 §7.1: the new run is stamped with the **turn's** topic, not
        // with whatever the model happened to put in `params.panel` — a stamp
        // the model can forget is a stamp that leaks the other topic's rows
        // into this run's `chat_history_read`.
        {
            let sm = parent_sessions
                .read()
                .await
                .clone()
                .expect("parent session manager installed");
            let sm = sm.lock().await;
            let handle = sm.get_session(&sid2).expect("the delegated run");
            assert_eq!(
                handle
                    .conversation
                    .as_ref()
                    .and_then(|c| c.panel_root())
                    .as_deref(),
                Some("root-turn"),
                "a delegated execute session inherits the turn's topic"
            );
        }

        // LLM names sid1 → continue that session.
        let resumed = tool
            .execute_with_context(
                serde_json::json!({
                    "action": "develop",
                    "params": { "brief": "continue" },
                    "conversation_id": sid1,
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert!(resumed.ok, "resume dispatch: {:?}", resumed.error);
        let resumed_body: serde_json::Value = serde_json::from_str(&resumed.content).unwrap();
        assert_eq!(
            resumed_body["session_id"].as_str(),
            Some(sid1.as_str()),
            "conversation_id continues the named execute session"
        );

        let _ = std::fs::remove_dir_all(&work_dir);
    }

    #[tokio::test]
    async fn test_intent_send_rejects_subagent_when_host_missing() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
            gateway_host: "127.0.0.1".to_string(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: Some(" `researcher` (Researcher);".into()),
            subagent_host: None,
            chat_execute: None,
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({
                    "target": "subagent:researcher",
                    "action": "research"
                }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.expect("error");
        assert!(err.contains("[subagents]"), "error: {err}");
        assert!(tool.spec().description.contains("researcher"));
    }

    #[tokio::test]
    async fn bare_specialist_name_uses_in_process_path() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
            gateway_host: "localhost.invalid.acowork.test".to_string(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: Some(" `researcher` (Researcher);".into()),
            subagent_host: None,
            chat_execute: None,
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({ "target": "researcher", "action": "research" }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.expect("error");
        assert!(
            err.contains("[subagents]"),
            "bare name must not fall through to Gateway; got: {err}"
        );
    }

    #[tokio::test]
    async fn test_intent_send_missing_target() {
        let tool = test_tool();
        let result = tool
            .execute_with_context(
                serde_json::json!({ "action": "schedule" }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(
            result
                .error
                .unwrap()
                .contains("Missing required parameter 'target'")
        );
    }

    /// Chat with a UUID `target` still must not hit Gateway (synthetic sender).
    #[tokio::test]
    async fn chat_ignores_llm_target_and_stays_in_process() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "synthetic-chat-host".into(),
            gateway_host: "localhost.invalid.acowork.test".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: Some(chat_link()),
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({
                    "target": "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c",
                    "action": "implement"
                }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.unwrap_or_default();
        assert!(
            err.contains("chat-log projection") || err.contains("session manager"),
            "must stay on inject path, not Gateway; got: {err}"
        );
        assert!(
            !err.contains("Gateway") && !err.contains("Intent delivery"),
            "must not reach Gateway; got: {err}"
        );
    }

    #[tokio::test]
    async fn test_intent_send_missing_action() {
        let tool = test_tool();
        let result = tool
            .execute_with_context(
                serde_json::json!({ "target": "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c" }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(
            result
                .error
                .unwrap()
                .contains("Missing required parameter 'action'")
        );
    }

    /// ADR-073 guard: a package id must be rejected before anything
    /// reaches the Gateway.
    #[tokio::test]
    async fn test_intent_send_rejects_package_id_target() {
        let tool = test_tool();
        let result = tool
            .execute_with_context(
                serde_json::json!({
                    "target": "com.example.calendar",
                    "action": "schedule"
                }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        let err = result.error.expect("should have error message");
        assert!(err.contains("INSTANCE UUID"), "error: {err}");
    }

    /// No Gateway listening: the tool reports the transport failure
    /// instead of pretending the Intent was sent. Port 0 is invalid for
    /// a TCP connect, so the request fails without depending on any
    /// locally bound service.
    #[tokio::test]
    async fn test_intent_send_reports_gateway_unreachable() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
            gateway_host: "localhost.invalid.acowork.test".to_string(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({
                    "target": "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c",
                    "action": "schedule",
                    "params": { "time": "10:00" }
                }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok, "intent_send without Gateway should return ok: false");
        let err = result.error.expect("should have error message");
        assert!(
            err.contains("Intent delivery request to Gateway failed"),
            "error should explain the transport failure, got: {err}"
        );
    }

    /// ADR-135 §9.10: a delegated execute turn may not ask a human and gives
    /// `hidden_tools_for_turn(true, Some(false))` the flag it needs to hide
    /// `ask_user_question` and auto-reject approvals.
    #[test]
    fn d25_delegated_execute_turn_is_human_free() {
        let surface = delegated_execute_surface("m-1", None);
        assert_eq!(surface.has_human, Some(false));
        assert!(surface.chat_session_id.is_empty(), "writes no group row");
        assert!(!surface.round_id.is_empty(), "still carries its round id");
        assert_eq!(surface.panel_root, None, "no topic, no stamp");
    }

    /// ADR-138 §7.1: a delegated turn carries the topic even when the run it
    /// lands in was not created for one (`Target::Existing`) — the session
    /// stamp is write-once, so the turn is the only place the topic can ride.
    #[test]
    fn a_delegated_turn_carries_its_topic_on_the_surface() {
        assert_eq!(
            delegated_execute_surface("m-1", Some(" root-1 ")).panel_root,
            Some("root-1".into())
        );
        assert_eq!(
            delegated_execute_surface("m-1", Some("  ")).panel_root,
            None,
            "a blank topic is no topic"
        );
    }

    /// Chat→execute dual text: envelope for the model, IntentDisplay for humans
    /// (same projection Gateway bot↔bot already writes).
    #[test]
    fn chat_execute_intent_gets_display_projection() {
        let action = "develop";
        let intent_params = serde_json::json!({
            "brief": "Unify scroll edge shadows on the desktop."
        });
        let display = crate::middleware::domain::agent::intent_turn::render_intent_display(
            "request",
            action,
            &intent_params,
        )
        .expect("prose params produce a display");
        assert!(
            display.body.contains("Unify scroll edge shadows"),
            "body should carry the brief: {}",
            display.body
        );
        let content = crate::middleware::domain::agent::intent_turn::render_intent_message(
            "inst-1",
            action,
            &intent_params,
            "m-1",
            "",
            "chat-1",
            "",
            "request",
            "",
            "",
        );
        assert!(
            content.starts_with("[intent:inst-1:develop]"),
            "content should be the machine envelope, got: {content}"
        );
        assert!(
            !content.starts_with('{'),
            "content must not be the raw action/params JSON"
        );
    }

    /// ADR-135 D20 R4: `target = "execute"` is chat's alone — a host with no
    /// `ChatExecuteLink` (the primary agent, any worker) may not reach it.
    #[tokio::test]
    async fn d20_execute_target_is_refused_without_a_chat_link() {
        let tool = IntentSendTool::new(IntentSendConfig {
            instance_id: "3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c".to_string(),
            gateway_host: "localhost.invalid.acowork.test".to_string(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({ "target": "execute", "action": "do" }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(
            result
                .error
                .unwrap_or_default()
                .contains("only available to the chat agent"),
            "must name the R4 rule"
        );
    }

    #[test]
    fn specialist_destination_accepts_bare_and_prefixed() {
        assert_eq!(specialist_destination("researcher"), Some("researcher"));
        assert_eq!(
            specialist_destination("subagent:researcher"),
            Some("researcher")
        );
        assert_eq!(specialist_destination("subagent:"), None);
        assert_eq!(
            specialist_destination("3f8c2a1b-4d5e-6f7a-8b9c-0d1e2f3a4b5c"),
            None
        );
        assert_eq!(specialist_destination("com.example.calendar"), None);
        assert_eq!(specialist_destination("execute"), None);
    }
}
