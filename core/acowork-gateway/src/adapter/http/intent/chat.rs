//! Mentions, chat-message, chat-append, chat-history, attachment download.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::Response,
    routing::{get, post},
};
use futures_util::TryStreamExt;
use serde::Deserialize;

use acowork_core::protocol::{CHAT_ATTACHMENTS_PARAM, ChatAttachmentMeta, TARGET_SESSION_PARAM};

use crate::http::routes::{ApiError, AppState};
use crate::service::intent::chat_client;
use crate::service::intent::chat_turn;
use crate::service::intent::delivery;
use crate::service::intent::gate::validate_session_config;
use crate::service::intent::policy::chat_grant;

use super::common::{
    exec_attachment_labels, intent_enforce_permissions, is_valid_row_id,
    normalize_attached_items, verify_sender_identity,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/intents/mentions", post(deliver_mentions))
        .route("/api/intents/chat-message", post(deliver_chat_message))
        .route(
            "/api/intents/chat-attachments/{target}/{session_id}/{attachment_id}/{message_id}",
            get(download_chat_attachment),
        )
        .route("/api/intents/chat-append", post(chat_append))
        .route("/api/intents/chat-history", get(chat_history_read))
}

/// Design 27 §7.3 / §9: an agent reads the Chat session history that its
/// Intent envelopes point at (`chat_history_read` tool). The caller must
/// verify its own node identity, and the user service enforces that the
/// `who` instance is a participant — the Gateway never trusts a claimed
/// session id. Count and bytes are hard-capped server-side so a model
/// cannot slurp an entire group chat into one context.
async fn chat_history_read(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ChatHistoryQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    verify_sender_identity(&state, &headers, &q.sender).await?;
    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("chat history requires the user service"))?;
    // Hard caps (§9): the tool description states them, the server enforces
    // them. The byte budget is approximate and is spent **from the newest row
    // backwards**: the store returns a page oldest-first (it is the tail window
    // of the conversation), and the rows no reader can afford to lose are the
    // most recent ones. Budgeting from the front would hand the Chat Router a
    // page that silently stops before the message it is being asked to route —
    // a short page is strictly better than a stale one. The newest row is kept
    // even when it alone exceeds the budget, so one oversized message can never
    // degrade into an empty page.
    const MAX_COUNT: usize = 50;
    const MAX_BYTES: usize = 32 * 1024;
    let count = q.count.clamp(1, MAX_COUNT);
    let offset = q.offset;
    let page = chat_client::read_messages(port, &q.session_id, &q.sender, offset, count)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    let (kept, truncated) =
        apply_page_budget(page.get("messages").and_then(|v| v.as_array()), MAX_BYTES);
    Ok(Json(serde_json::json!({
        "session_id": q.session_id,
        "offset": offset,
        "count": kept.len(),
        "truncated": truncated,
        "messages": kept,
    })))
}

/// Spend a chat-history page's byte budget from the **newest** row backwards
/// and report whether older rows had to be dropped.
///
/// `messages` arrives oldest-first (it is the tail window of the conversation),
/// so the front of the slice is the oldest context and the back is what the
/// reader is actually asking about. Budgeting from the front would silently
/// remove the newest rows — for the Chat Router that means routing a message
/// whose own row was dropped (ADR-099). The newest row is always kept, even if
/// it alone exceeds `max_bytes`: one oversized message must never degrade into
/// an empty page. The output stays chronological.
pub(crate) fn apply_page_budget(
    messages: Option<&Vec<serde_json::Value>>,
    max_bytes: usize,
) -> (Vec<serde_json::Value>, bool) {
    let mut kept: Vec<serde_json::Value> = Vec::new();
    let mut truncated = false;
    if let Some(arr) = messages {
        let mut bytes = 0usize;
        for m in arr.iter().rev() {
            let len = serde_json::to_string(m).map(|s| s.len()).unwrap_or(0);
            if !kept.is_empty() && bytes + len > max_bytes {
                truncated = true;
                break;
            }
            bytes += len;
            kept.push(m.clone());
        }
        kept.reverse();
    }
    (kept, truncated)
}

#[derive(Debug, Deserialize)]
struct ChatHistoryQuery {
    /// The calling agent's instance identity (participant-checked by the
    /// user service; verified against the node token by the Gateway).
    sender: String,
    session_id: String,
    #[serde(default)]
    offset: usize,
    #[serde(default = "default_history_count")]
    count: usize,
}

fn default_history_count() -> usize {
    20
}

/// Body of `POST /api/intents/chat-append` (plan 3.0).
#[derive(Debug, Deserialize)]
struct ChatAppendRequest {
    /// The agent instance writing the row — a participant of the session.
    pub from: String,
    pub chat_session_id: String,
    /// `"execution_round"` | `"system_notice"` | `"agent_message"`.
    /// The first is the contentless reference row a Runtime writes when one of
    /// its rounds belongs to this chat (ADR-106 D3); `agent_message` is a
    /// chat-native answer — since ADR-106 D12 that is only the Chat Router
    /// replying in its own words, because an execution turn's answer and the
    /// agent-to-agent exchange live in the round's projection, not in this
    /// channel. `user_message` stays on the human surface — this relay exists
    /// for Runtime-owned kinds only.
    pub kind: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub body: String,
    /// Row meta; `message_id` is required (the store's idempotency key —
    /// a redelivered card or pointer never doubles).
    pub meta: serde_json::Value,
}

/// Kinds the Runtime may write through the chat-append relay (ADR-106 D1).
/// `execution_round` is the reference row a round of execution work opens in the
/// chat — the only `exec → chat` write that remains — `agent_message` is a
/// chat-native answer (the router replying itself), and `system_notice` is a
/// channel fact (`budget_exhausted` / `truncated` / `unavailable`; a failed
/// delivery is a live alert since 2026-11-06, not a row). Decision cards, the terminal echo of an execution turn and
/// the agent-to-agent exchange are no longer chat rows at all: their content
/// lives in the round's projection, so copying them here would put a second,
/// staler answer in the transcript. `user_message` is never a
/// Runtime-owned kind (the human surface writes it).
fn chat_append_kind_allowed(kind: &str) -> bool {
    acowork_core::intent::chat_kinds::is_appendable(kind)
}

/// The mailbox request a Runtime-owned chat row closes, if any.
///
/// Since ADR-106 D12 exactly one row on this relay can answer a tracked
/// request: the Chat Router's own `agent_message`, threaded under the human
/// `user_message` it replied to — and that row's id IS the request id, because
/// the Gateway delivers a chat turn under the id of the row it wrote. The
/// round's reference row closes nothing (its turn answers through the
/// write-back), and a notice answers nothing either.
fn answered_request(kind: &str, meta: &serde_json::Value) -> Option<String> {
    if kind != acowork_core::intent::chat_kinds::AGENT_MESSAGE {
        return None;
    }
    meta.get("in_reply_to")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `POST /api/intents/chat-append` — the Runtime's chat-row relay
/// (design 27 §5.5.4, plan 3.0). The round's reference row, the router's own
/// answer and the notices are business facts, and §5.5.5 names the Runtime
/// as their writer; the Chat store itself is loopback-only behind the Gateway's
/// system surface. Same-source discipline as the §5.5.1 write-back: the
/// Runtime never talks to the user service directly. Identity follows
/// D4 — the node token must attribute `from`; the body is not trusted.
async fn chat_append(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ChatAppendRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    verify_sender_identity(&state, &headers, &req.from).await?;
    if !chat_append_kind_allowed(&req.kind) {
        return Err(ApiError::unprocessable_entity(
            "chat-append accepts execution_round, system_notice and agent_message only",
        ));
    }
    if req
        .meta
        .get("message_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .is_empty()
    {
        return Err(ApiError::unprocessable_entity(
            "chat-append requires meta.message_id (idempotency key)",
        ));
    }
    let user_port = {
        let gw = state.gateway_state.read().await;
        gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port)
    };
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("chat store requires the user service"))?;
    let session = chat_client::load_session(port, &req.chat_session_id)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    if !session.participants.iter().any(|p| p.id() == req.from) {
        return Err(ApiError::forbidden(
            "writer is not a participant of the chat session",
        ));
    }
    // The router's own answer is the answer the mailbox is still waiting for —
    // capture the coordinate before `meta` moves into the append.
    let answers_request = answered_request(&req.kind, &req.meta);
    // Remember who wrote the row before `req` moves into the append: the
    // writer's identity is the responder-side half of the activity stamp.
    let writer = req.from.clone();
    let chat_session_id = req.chat_session_id.clone();
    chat_client::append_message(
        port,
        &req.chat_session_id,
        &chat_client::AppendMessage {
            from: req.from,
            to: req.to,
            kind: req.kind,
            body: req.body,
            meta: req.meta,
            attachment_ids: Vec::new(),
        },
    )
    .await
    .map_err(|e| ApiError::unprocessable_entity(&e))?;
    // Design 27 §5.5.1 scopes the sweeper's fallback receipt to "Runtime
    // crashed / no event at all". A row the responder just wrote through
    // this relay is the opposite of no event: its process is up and its
    // turn is producing facts. Re-arm that responder's open requests in
    // this Chat session so the response deadline measures silence, not
    // wall-clock time since delivery — otherwise a long turn (approval
    // cards, a long tool chain) is declared crashed while it is still
    // working, and the Chat surface shows a `failed` beside a live session.
    //
    // Done after the append, never before: a row the store rejected is not
    // evidence of anything, and the ordering discipline is the same one the
    // `mark_answered` below follows (§7.1 — close only once the answer is on
    // the surface).
    {
        let gw = state.gateway_state.read().await;
        if let Some(mb) = gw.intent_mailbox.as_deref()
            && mb.touch_activity(&writer, &chat_session_id) > 0
        {
            tracing::debug!(
                responder = %writer,
                chat_session_id = %chat_session_id,
                "intent request deadline re-armed by responder activity"
            );
        }
    }
    // §7.1: close the request only now that the answer is on the surface. A row
    // the Runtime wrote through this relay can be the ONLY answer a chat turn
    // leaves — the router replies without opening a round, so there is no
    // write-back beside it — and without this its mailbox entry would stay open
    // until the sweeper filed a "no answer will arrive" receipt beside a chat
    // that had already read the real one.
    if let Some(reply_to) = answers_request {
        let gw = state.gateway_state.read().await;
        if let Some(mb) = gw.intent_mailbox.as_deref() {
            let _ = mb.mark_answered(&reply_to);
        }
    }
    Ok(Json(serde_json::json!({ "status": "ok" })))
}

// ── Group-chat mentions (design 27 §5.3) ────────────────────────────────

/// Body of `POST /api/intents/mentions`.
#[derive(Debug, Deserialize)]
pub struct MentionRequest {
    /// The group Chat session the message was posted in.
    pub chat_session_id: String,
    /// The human sender's user id — must be a participant.
    pub from_user: String,
    /// Explicit target agent instances (the client resolves @name to
    /// instance ids; the Gateway never parses free text — §5).
    ///
    /// **Empty is meaningful** (ADR-105): the human addressed nobody, so the
    /// group's default responder answers — or, with no responder configured,
    /// the message is stored and no agent wakes (§5.3.1's historical rule).
    /// Empty therefore no longer means "not a fan-out"; it means "you decide".
    #[serde(default)]
    pub targets: Vec<String>,
    /// ADR-106 D6/D7's explicit address: which execution session the human
    /// named, per mentioned agent (`agent instance id → session id`). An address
    /// is a fact the human supplied, so it is never re-decided. A key that is
    /// not in `targets` is refused rather than ignored — dropping an address the
    /// human chose would silently turn "continue that session" into "guess one".
    ///
    /// **Card-answer channel only** (ADR-135 D27 retired the `@` picker that
    /// used to fill it): a level-3 `session_choice` card is still written by the
    /// Runtime's `emit_session_choice` (the chat agent's own session, ADR-135
    /// D22), and answering that card IS a delivery the human chose. So this
    /// field keeps a live producer — the card answer — and stays.
    #[serde(default)]
    pub target_sessions: std::collections::HashMap<String, String>,
    /// ADR-106 D6 level 5's cheap escape: "continue nothing, this is new work".
    /// It takes the ladder's continuation branch away (level 3 is skipped) while
    /// the new session's brief still comes from the chat agent.
    ///
    /// **Per target, on purpose.** A fan-out delivers one utterance to several
    /// agents, and the human can only refuse continuation for the one they were
    /// answering: a blanket flag would make `@A @B` with "new task" picked for A
    /// silently start a new session for B too, rewriting a routing decision nobody
    /// addressed. A target named here must not also appear in `target_sessions`
    /// (an address and a refusal to continue are contradictory), and an id that is
    /// not a target of this message is refused like a stray `target_sessions` key.
    #[serde(default)]
    pub force_new_for: Vec<String>,
    /// The message text (already archived as a `user_message` row by
    /// the chat write entry; this endpoint only fans out Intents).
    pub text: String,
    /// ADR-106 D6 level 1: the id of the chat row this message answers. When
    /// that row is an `execution_round` reference, the message is addressed to
    /// the round's execution session and the turn never reaches the Chat
    /// Router — replying to a block is addressing, not a guess.
    ///
    /// Empty, or a row that is not a reference, means "not addressed": the
    /// ladder continues at its next level and the sender's `@` (or the group's
    /// default responder) decides. A reply to a block therefore outranks an
    /// `@` typed into the same composer, which is the honest precedence — the
    /// human pointed at a specific round of work.
    #[serde(default)]
    pub in_reply_to: String,
    /// Optional conversation continuation (empty → new conversation).
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// Design 27 §4.2.1 / §5.3: ids of attachments already uploaded to this
    /// group Chat session's `files/` dir. The Gateway pins them on the shared
    /// `user_message` row (so history renders and downloads them) and
    /// forwards their ids into each mentioned agent's execution turn — the
    /// Runtime then pulls the bytes over node-auth HTTP against the shared
    /// row (`in_reply_to`). Empty = a plain text mention.
    #[serde(default)]
    pub attachment_ids: Vec<String>,
    /// ADR-046 union, group form — the workspace references the composer
    /// carried ("Add to Chat" on a doc-library entry). Ids + a node-local
    /// `absPath`, never bytes: they ride each target's Intent arm exactly as
    /// they do on `chat-message`, and the shared row keeps only the display
    /// projection. Empty = a plain mention.
    #[serde(default)]
    pub attached_items: Vec<serde_json::Value>,
    /// ADR-106 D6: answering a Chat choice card is a **re-delivery of the human's
    /// own utterance**, now addressed — and a re-delivery must not become a second
    /// row. The original row's id is therefore passable here exactly as it is on
    /// `chat-message`: the store dedupes on it, so the transcript keeps one message
    /// while the addressed turn still goes out. Empty = the Gateway mints one.
    #[serde(default)]
    pub message_id: Option<String>,
    /// One-step send, group form — see [`ChatMessageRequest::interrupt`]. A
    /// fan-out declares it once for the utterance: the human made one choice
    /// when they pressed send, and per-target interruption would be a second
    /// decision nobody asked about.
    #[serde(default)]
    pub interrupt: Option<bool>,
}

/// ADR-106 D6/D7: refuse a group address the Gateway could not honour.
///
/// An address that cannot be attached to a target of this message must not be
/// dropped — dropping one silently turns "continue the session the human named"
/// into "let a model guess one", which is exactly the failure D6 exists to
/// remove. So a stray key, a blank session id, and the contradiction of naming a
/// session while also refusing continuation are all client bugs and answer 400.
fn validate_mention_addresses(
    target_sessions: &std::collections::HashMap<String, String>,
    force_new_for: &[String],
    targets: &[String],
) -> Result<(), ApiError> {
    for (target, sid) in target_sessions {
        if sid.trim().is_empty() {
            return Err(ApiError::bad_request(&format!(
                "`target_sessions`['{target}'] is empty — an address must name a session"
            )));
        }
        if !targets.iter().any(|t| t == target) {
            return Err(ApiError::bad_request(&format!(
                "`target_sessions` names '{target}', which this message does not deliver to"
            )));
        }
    }
    for target in force_new_for {
        if !targets.iter().any(|t| t == target) {
            return Err(ApiError::bad_request(&format!(
                "`force_new_for` names '{target}', which this message does not deliver to"
            )));
        }
        if target_sessions.contains_key(target) {
            return Err(ApiError::bad_request(&format!(
                "'{target}' has both an addressed session and `force_new_for` — an address already decides"
            )));
        }
    }
    Ok(())
}

/// The `params` payload of a chat delivery — the one place the Chat Router's
/// input keys are assembled.
///
/// Both chat entries (`chat-message` 1:1 and `chat-mention` fan-out) hand the
/// round to the Runtime as `params_json`, and the Runtime reads keys out of it
/// by name: `message`, `chat_attachment_ids`, `chat_attachments`, `chat_kind`.
/// There is no shared struct on the wire, so a key renamed (or
/// mistyped) on this side is not a compile error — and because the Runtime's
/// reader is deliberately tolerant, it is not a runtime error either: the turn
/// simply routes as if it carried nothing. Building both entries here, with the
/// attachment key taken from [`CHAT_ATTACHMENTS_PARAM`], is what keeps the two
/// halves of that contract in one place.
///
/// `attachments` is the **stored** metadata (the user service re-reads it from
/// the session's `files/` dir), never a client claim; ids travel separately on
/// the envelope, and the bytes never travel at all (design 27 §4.2.1).
///
/// `address` is ADR-106 D6/D7's explicit addressing: the execution session the
/// human named (by replying to that round's block, or by picking the session in
/// the second-level `@`), whether the agent was addressed at all, and whether
/// continuation was refused. The session rides `params` under
/// [`TARGET_SESSION_PARAM`] so addressing needs no wire change, and the Runtime
/// reads it **before** the Chat Router — an addressed turn is never guessed at.
/// What one Chat delivery was addressed to (ADR-106 D6/D7). Grouped into one
/// argument because the three facts always travel together: an address, whether
/// the human named the agent at all, and whether they refused continuation.
#[derive(Debug, Clone, Copy, Default)]
struct DeliveryAddress<'a> {
    /// Execution session named by a reply to its block (D6 level 1) or by the
    /// second level of the `@` (level 2).
    session: Option<&'a str>,
    /// The agent was explicitly named by the human. With no address this is what
    /// lets the Runtime apply level 3 ("exactly one routable session → deliver"),
    /// a rule that must never fire for a message nobody addressed.
    explicit_mention: bool,
    /// The human asked for new work, so no session may be continued.
    force_new: bool,
}

fn chat_delivery_params(
    text: &str,
    attachment_ids: &[String],
    attachments: &[ChatAttachmentMeta],
    chat_kind: &str,
    address: DeliveryAddress<'_>,
) -> serde_json::Value {
    let mut params = serde_json::json!({
        "message": text,
        "chat_attachment_ids": attachment_ids,
        "chat_kind": chat_kind,
    });
    params[CHAT_ATTACHMENTS_PARAM] = serde_json::to_value(attachments)
        // `Vec<ChatAttachmentMeta>` has no map keys to fail on; degrade to
        // "no attachments" rather than to a broken params object.
        .unwrap_or(serde_json::Value::Null);
    // Absent rather than empty: an empty session id is not "addressed at
    // nothing", it is malformed, and the Runtime's reader must be able to tell
    // the two apart.
    if let Some(sid) = address.session.map(str::trim).filter(|s| !s.is_empty()) {
        params[TARGET_SESSION_PARAM] = serde_json::Value::String(sid.to_string());
    }
    // Written only when true: the two flags are routing opinions, and a params
    // object full of `false` noise would put them in the model's prompt for
    // every turn that never had one.
    if address.explicit_mention {
        params[acowork_core::protocol::EXPLICIT_MENTION_PARAM] = serde_json::Value::Bool(true);
    }
    if address.force_new {
        params[acowork_core::protocol::FORCE_NEW_PARAM] = serde_json::Value::Bool(true);
    }
    params
}

/// ADR-106 D6 level 1: replying to a block IS addressing.
///
/// The `execution_round` reference row names the execution session and the agent
/// instance that owns it, so a reply to that row can be delivered without asking
/// a model what it was about. Returns `(agent instance, execution session)` when
/// the fetched row is a reference row carrying both coordinates; anything else
/// (a card, a plain utterance, a row that is not in this session) yields `None`
/// and the caller keeps its own path.
///
/// Scope is what makes this safe rather than convenient: the row was read
/// through a participant-checked fetch **inside this chat session**, so a
/// reference cannot be smuggled in from another chat (acceptance 9).
fn addressed_execution_round(row: Option<&serde_json::Value>) -> Option<(String, String)> {
    let row = row?;
    if row["kind"].as_str() != Some(acowork_core::intent::chat_kinds::EXECUTION_ROUND) {
        return None;
    }
    let meta = &row["meta"];
    let agent = meta["agent_instance_id"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    let session = meta["agent_session_id"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    Some((agent.to_string(), session.to_string()))
}

/// `POST /api/intents/mentions` — the group-chat send entry (§5): the human
/// utterance is ONE `user_message` row carrying the agents the sender named in
/// its `mentions` field (§5.3.1); each named agent gets its own routed delivery
/// (initiator role, §5.4.5) and opens its own `execution_round` reference row
/// under that row (ADR-106 D12 — the turn's answer is read back through the
/// round's projection, it is not a second chat row). The session's repo binding
/// is injected server-side (§4.1).
///
/// **Un-addressed messages come here too** (ADR-105). `targets: []` means the
/// human named nobody, which is the overwhelmingly common way to answer an
/// agent that just spoke — and which used to be handed to the plain chat write
/// entry, where it was stored and forgotten. The group's configured default
/// responder takes the turn; with none configured the row is archived exactly
/// as before, and the response says so (`routed: "archived"`).
async fn deliver_mentions(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::http::auth_middleware::AuthContext>>,
    Json(req): Json<MentionRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Identity: a mention is a user action. In multi-user mode the auth
    // middleware has verified the user token and inserted the `AuthContext`
    // extension (ADR-076 §决策 4 — the token-derived identity is read from
    // the extension, never from a raw request header); `from_user` must
    // equal that verified identity — never a client claim (D4 discipline).
    let verified_user = auth
        .as_ref()
        .map(|axum::extract::Extension(c)| c.effective_user_id().to_string())
        .unwrap_or_default();
    if verified_user.is_empty() || verified_user != req.from_user {
        return Err(ApiError::unauthorized(
            "mention sender must match the authenticated user",
        ));
    }
    // Same three proofs as `chat-message` (§4.2): count ceiling, payload
    // ceiling, and one parse per entry against the Runtime's own union. A
    // reference the Agent could not read must never reach the transcript as
    // evidence of something that was never delivered — one check on each side,
    // one agreed set of items.
    let attached_items = normalize_attached_items(&req.attached_items)?;
    // Display-only projection of the same list, so the row and every target's
    // turn describe one and the same turn.
    let exec_attachments = exec_attachment_labels(&attached_items);
    // A group message may carry text, attachments, or both — but not neither.
    // Targets are optional since ADR-105: an empty list asks the Gateway to
    // resolve the group's default responder (or archive, when it has none).
    if req.text.trim().is_empty() && req.attachment_ids.is_empty() && exec_attachments.is_empty() {
        return Err(ApiError::bad_request(
            "a group message needs text and/or attachments",
        ));
    }

    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    let (mqtt, registry) = (
        state.mqtt_gateway_client.clone(),
        state.agent_registry.clone(),
    );
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("chat sessions require the user service"))?;

    // Server-side truth about the session: participants + repo binding.
    let session = chat_client::load_session(port, &req.chat_session_id)
        .await
        .map_err(|e| ApiError::not_found(&format!("chat session not loadable: {e}")))?;
    if !session.participants.iter().any(|p| p.id() == req.from_user) {
        return Err(ApiError::forbidden("mention sender is not a participant"));
    }
    // ADR-099: the surface travels with the delivery — the receiving router
    // picks its prompt variant from it and must never infer it.
    let chat_kind = session.kind.clone();
    let repo = session.repo.clone().unwrap_or_default();

    // ── Routing (ADR-105) ───────────────────────────────────────────────
    // An explicit @ is the human's own answer to "who handles this", so the
    // targets are used as given. With no @ the group's default responder — if
    // it has one and it is still a live agent member — answers instead; with
    // neither, the message keeps the historical archive-only behaviour (§5.3.1
    // before ADR-105): it is stored, no agent wakes, no error.
    //
    // Resolved BEFORE the row is written because the decision belongs on the
    // row: `auto_routed_to` is a fact of that utterance ("this one went to X
    // without being addressed to X"), not a separate event to reconcile later.
    //
    // ADR-106 D6: the ladder's first rung is checked first. A reply to a block
    // names both the agent and the execution session, so it resolves the target
    // the same way an `@` does — from a durable row, never from a guess.
    let replied_round = if req.in_reply_to.trim().is_empty() {
        None
    } else {
        chat_client::message_by_id(
            port,
            &req.chat_session_id,
            &req.from_user,
            req.in_reply_to.trim(),
        )
        .await
        .ok()
        .flatten()
    };
    let addressed = addressed_execution_round(replied_round.as_ref());
    let (auto_routed_to, targets): (Option<String>, Vec<String>) = match &addressed {
        // The session the reply named travels in `addressed` itself, which the
        // fan-out reads per target — it is not this decision's business.
        Some((agent, _)) => (Some(agent.clone()), vec![agent.clone()]),
        None => {
            let responder = if req.targets.is_empty() {
                session.live_default_responder().map(str::to_string)
            } else {
                None
            };
            let targets: Vec<String> = if req.targets.is_empty() {
                responder.iter().cloned().collect()
            } else {
                req.targets.clone()
            };
            (responder, targets)
        }
    };

    // ADR-106 D7: an address is a fact the human supplied, so it is never
    // dropped and never re-decided — see [`validate_mention_addresses`].
    validate_mention_addresses(&req.target_sessions, &req.force_new_for, &targets)?;

    // An `@` that names an agent outside this Chat's roster is refused here,
    // before the shared row exists. Not a politeness: a human-authored round's
    // answer is read from the block this Chat projects for that agent's round,
    // so an agent with no surface here would run and answer into nowhere. And
    // it is never a silent drop — §5.4.5 R4's rule is to refuse and say so, in
    // the same shape as `dispatch_task`'s gate.
    {
        let outsiders: Vec<&str> = targets
            .iter()
            .filter(|t| !session.participants.iter().any(|p| p.id() == **t))
            .map(String::as_str)
            .collect();
        if !outsiders.is_empty() {
            return Err(ApiError::bad_request(&format!(
                "@ names an agent that is not a participant of this session: {}",
                outsiders.join(", ")
            )));
        }
    }

    // §5.3.1 (Wave 2B): one human utterance is ONE `user_message` row;
    // the mentioned targets are a field on it (`mentions`), not N copies
    // of the same text. 落库先于投递 (§5.1): if the row cannot be written
    // the whole fan-out is refused — the message would have no durable
    // address and no reply coordinate.
    //
    // `mentions` keeps its meaning — the agents the HUMAN named — so an
    // auto-routed target never appears there (the transcript would draw a
    // chip the sender never typed). The auto decision travels in
    // `auto_routed_to`, which records where the sentence went and drives no
    // rendering: a surface's wait line claims its OWN send only, keyed by the
    // `message_id` returned below and ended by the first row that answers it
    // (ADR-106 D9 / D14, superseding ADR-105 D4's evidence-slot reading).
    let row_id = match req.message_id.as_deref().map(str::trim) {
        None | Some("") => uuid::Uuid::new_v4().to_string(),
        Some(id) if is_valid_row_id(id) => id.to_string(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "message_id must be 1-64 chars of [A-Za-z0-9_-]",
            ));
        }
    };
    let mut meta = serde_json::json!({
        "message_id": row_id,
        "mentions": req.targets,
        "repo": repo,
        "exec_attachments": exec_attachments,
    });
    // ADR-106 D6 level 1: the block this utterance answers, so the transcript
    // can render the reply inside that block instead of beside it.
    //
    // ADR-106 D15 (2026-11-06) made the coordinate a durable fact the store
    // vetoes: a row may only name a coordinate that resolves to a row in this
    // log. So the quote is recorded *only when it resolved* — `replied_round`
    // is the row the ladder found above. When the human answered a card that is
    // not in the log (cleaned up, or a stale client id), the routing already
    // fell through to a plain turn (§5.5.4: the utterance is never dropped);
    // the row must then carry no coordinate at all — an origin row, which D15
    // always accepts. Recording the dangling id would have the store reject the
    // append and turn a human's plain message into a 5xx, which is the opposite
    // of "not dropped".
    if replied_round.is_some() && !req.in_reply_to.trim().is_empty() {
        meta["in_reply_to"] = serde_json::Value::String(req.in_reply_to.trim().to_string());
    }
    if let Some(responder) = auto_routed_to.as_deref()
        && let Some(map) = meta.as_object_mut()
    {
        map.insert(
            "auto_routed_to".to_string(),
            serde_json::Value::String(responder.to_string()),
        );
    }
    // The stored row's attachment metadata (name / mime / size, re-read from
    // the session's `files/` dir by the store) rides along to every mentioned
    // agent, so its Chat Router sees what this turn actually carried. Ids still
    // travel on the envelope; the bytes never travel at all (design 27 §4.2.1).
    let opened = match chat_turn::open(
        port,
        &session,
        chat_turn::Turn {
            session_id: &req.chat_session_id,
            from: &req.from_user,
            to: "",
            message_id: &row_id,
            body: &req.text,
            meta,
            attachment_ids: req.attachment_ids.clone(),
        },
    )
    .await
    {
        Ok(opened) => opened,
        Err(e) => {
            return Err(ApiError::service_unavailable(&format!(
                "user_message chat row append failed — mention fan-out refused: {e}"
            )));
        }
    };
    let chat_attachments = opened.attachments;

    // Archive-only: the row is the whole outcome. Reported explicitly so a
    // caller can tell "nobody was asked" from "everybody was and they all
    // failed" — the two used to be indistinguishable (and both silent).
    if targets.is_empty() {
        return Ok(Json(serde_json::json!({
            "message_id": row_id,
            "routed": "archived",
            "results": [],
        })));
    }

    if mqtt.is_none() || registry.is_none() {
        return Err(ApiError::internal(
            "Gateway MQTT control plane is not available",
        ));
    }

    let mut results = Vec::new();
    for target in &targets {
        // Resolve + target-side permission view.
        let target_info = {
            let gw = state.gateway_state.read().await;
            gw.resolve_installed_key(target)
                .and_then(|k| gw.installed(&k).cloned())
        };
        let Some(target_info) = target_info else {
            results.push(serde_json::json!({
                "target": target, "status": "failed",
                "error_code": "target_not_installed",
            }));
            report_delivery_alert(
                port,
                &req.chat_session_id,
                target,
                &row_id,
                "target_not_installed",
            )
            .await;
            continue;
        };
        if intent_enforce_permissions(&state).await
            && !target_info.manifest.permissions.iter().any(|p| {
                use acowork_core::Permission;
                match p {
                    Permission::IntentReceive(None) => true,
                    Permission::IntentReceive(Some(s)) => {
                        s == &target_info.manifest.agent_id
                            || s == &target_info.instance_id
                            || s == &req.from_user
                    }
                    _ => false,
                }
            })
        {
            // A human mention is not an agent send — only the receive
            // side can deny it (§5: the owner of the conversation is the
            // human message).
            results.push(serde_json::json!({
                "target": target, "status": "failed",
                "error_code": "not_authorized",
            }));
            report_delivery_alert(
                port,
                &req.chat_session_id,
                target,
                &row_id,
                "not_authorized",
            )
            .await;
            continue;
        }

        // Per-target delivery coordinate: the mailbox entry (and thus the
        // write-back + sweeper tracking) addresses this uuid; the durable
        // row it answers is the shared `user_message` above (`in_reply_to`
        // → recorded as `result_ref`, read back by `deliver_response`).
        let message_id = uuid::Uuid::new_v4().to_string();
        // This target's place on the ladder (ADR-106 D6/D7). A level-1 reply
        // names the round's own session; a level-2 pick names the session the
        // human chose for this agent. A refusal to continue is dropped wherever
        // an address exists: the Runtime must never read "continue exactly this
        // session" and "start a new one" in one turn.
        let address = match &addressed {
            Some((agent, sid)) if agent == target => DeliveryAddress {
                session: Some(sid.as_str()),
                explicit_mention: true,
                force_new: false,
            },
            _ => {
                let picked = req.target_sessions.get(target).map(String::as_str);
                DeliveryAddress {
                    session: picked,
                    // Per-target on purpose: in a fan-out the human may have @-ed
                    // two agents while a third arrives as the group's default
                    // responder (ADR-105). Auto-routing is configuration, not an
                    // address, so level 3 must not fire for it.
                    explicit_mention: req.targets.iter().any(|t| t == target),
                    force_new: picked.is_none() && req.force_new_for.iter().any(|f| f == target),
                }
            }
        };
        let mut params = chat_delivery_params(
            &req.text,
            &req.attachment_ids,
            &chat_attachments,
            &chat_kind,
            address,
        );
        // The Intent's attachment arm, per target: every mentioned agent gets
        // the same references the human attached to the one utterance.
        if !attached_items.is_empty() {
            params
                .as_object_mut()
                .expect("chat params are an object")
                .insert(
                    "attached_items".to_string(),
                    serde_json::json!(&attached_items),
                );
        }
        let dreq = delivery::DeliveryRequest {
            aware_users: Vec::new(),
            message_id: message_id.clone(),
            // §4.2: a human-initiated round carries no agent conversation
            // — it never counts against the R4 budget; continuity lives in the
            // Chat transcript's reference rows and the addressing ladder
            // (ADR-106 D6), not in a conversation id.
            conversation_id: String::new(),
            from_instance: req.from_user.clone(),
            from_session_id: String::new(),
            target_instance: target.clone(),
            action: "chat".to_string(),
            params_json: params.to_string(),
            source_chat_session_id: req.chat_session_id.clone(),
            // A group `@` addresses the target **in this Chat**, and the
            // roster gate above established that every target here is a member
            // of it — so the surface is granted, and the round's reference row
            // belongs here. This is the case the rule keeps: `@B` is what puts
            // B in the group.
            chat_grant: chat_grant(&req.chat_session_id, true, Some(true)),
            repo: repo.clone(),
            session_config_json: String::new(),
            // §5.4.5 role table: a group @ is human input — the target
            // answers as initiator, not responder (keeps `intent_send`,
            // and `ask_user_question` per answerability).
            kind: "user_message".to_string(),
            in_reply_to: row_id.clone(),
            status: String::new(),
            // A human wrote the row this delivery answers.
            has_human: Some(true),
            // Forward the attachment ids so the Runtime pulls the bytes
            // against the shared row (`in_reply_to` = `row_id`).
            chat_attachment_ids: req.attachment_ids.clone(),
            // ADR-106 D3: the shared `user_message` row this fan-out serves.
            // `message_id` above is this target's own delivery uuid and names
            // no row — the declared coordinate is what the Runtime threads the
            // round's reference row and any card under.
            chat_row_id: row_id.clone(),
            interrupt: req.interrupt,
            // Group fan-out stays with the router: which of the mentioned
            // agents owns which execution session is not something the
            // Gateway can attribute to a single id (ADR-100).
        };
        let outcome = state
            .intent_delivery
            .wake_and_deliver(
                &dreq,
                acowork_core::timeout_config::constants::INTENT_DEFAULT,
            )
            .await;
        let failed = match outcome {
            Ok(()) => None,
            Err(e) => Some((e.code(), e.to_string())),
        };
        results.push(match failed.as_ref() {
            None => serde_json::json!({
                "target": target, "message_id": message_id, "status": "delivered",
            }),
            Some((code, error)) => serde_json::json!({
                "target": target, "message_id": message_id, "status": "failed",
                "error_code": code, "error": error,
            }),
        });
        if let Some((code, _)) = failed {
            report_delivery_alert(port, &req.chat_session_id, target, &row_id, code).await;
        }
    }

    Ok(Json(serde_json::json!({
        "message_id": row_id,
        "routed": if auto_routed_to.is_some() { "responder" } else { "mentions" },
        "results": results,
    })))
}

/// Report a failed delivery **live** (ADR-105 D5, revision 2026-11-06).
///
/// A surface may read this fan-out's `results` to decide whether its OWN send is
/// worth claiming as in flight (ADR-106 D9), but that response is seen by the
/// posting device alone. So the failure has to reach the Chat — but as news, not
/// as history: the receipt used to be a durable `system_notice` row, written on
/// the **target's** behalf, and nothing ever retracted it. A send that failed and
/// was then retried successfully still carried "the message wasn't delivered" in
/// the transcript weeks later, and every reload painted it again.
///
/// What replaces it is an in-memory alert on the user service, attached to the
/// human row this delivery owed and served as `delivery.alert` until it expires
/// (`acowork_user::chat_alerts`). Nothing is appended, so nothing has to be
/// cleaned up later: the receipt stops existing exactly when it stops being true.
///
/// Best-effort: an alert that cannot be recorded costs the receipt, never the
/// send (the human row is already durable).
async fn report_delivery_alert(
    port: u16,
    chat_session_id: &str,
    target: &str,
    row_id: &str,
    error_code: &str,
) {
    if let Err(e) =
        chat_client::record_delivery_alert(port, chat_session_id, row_id, target, error_code).await
    {
        tracing::warn!(
            chat_id = %chat_session_id,
            target = %target,
            error = %e,
            "delivery_failed alert not recorded — non-fatal"
        );
    }
}

/// Body of `POST /api/intents/chat-message`.
#[derive(Debug, Deserialize)]
pub struct ChatMessageRequest {
    /// The `user_agent` Chat session the message is posted in (§5.4.4).
    pub chat_session_id: String,
    /// The human sender — must match the authenticated user.
    pub from_user: String,
    /// The message text.
    pub text: String,
    /// ADR-106 D6 level 1: the round block this message answers, as its
    /// reference row's `message_id`. A reply to a reference row names its
    /// execution session and the agent that owns it, so the turn is delivered
    /// there deterministically and no model has to guess what it was about.
    /// It is NOT an answer mechanism: a card is no longer a chat row (D8), and
    /// answering one goes to the execution session's own write entry.
    /// Empty = a plain message.
    #[serde(default)]
    pub in_reply_to: String,
    /// ADR-106 D7's second-level `@`, 1:1 form: the execution session the human
    /// picked for this message. With one agent in the chat the first level is
    /// degenerate, so the picker opens straight on sessions. Empty = no address
    /// (and a plain DM message is therefore a level-5 turn, not a continuation).
    /// **Answering channel** (ADR-106 revision 2026-11-04, narrow retirement):
    /// the `@` picker no longer produces this field — it delivers level-3
    /// continuation-card answers only, the group form being `target_sessions`.
    #[serde(default)]
    pub target_session: Option<String>,
    /// ADR-106 D6's cheap escape from continuation — "new work, continue
    /// nothing". Consulted only when this message carries no session address.
    #[serde(default)]
    pub force_new: bool,
    /// on a chat message that opens a new execution turn (model / workspace
    /// / reasoning-effort chosen on the Chat surface before sending). Only
    /// a shape-checked object of string values; the Runtime clamps it to the
    /// target's allowed set at execution-session creation (§13-6). Absent /
    /// null = target defaults.
    #[serde(default)]
    pub session_config: Option<serde_json::Value>,
    /// Design 27 §4.2.1: ids of attachments already uploaded to this Chat
    /// session's `files/` dir. The Gateway pins them on the durable
    /// `user_message` row (so history renders and downloads them) and
    /// forwards their bytes into the execution turn (design 27 §4.2.1
    /// chat-attachment path). Empty = a plain text message.
    #[serde(default)]
    pub attachment_ids: Vec<String>,
    /// Client-supplied row id: the composer's optimistic bubble already minted
    /// one, and the SAME id lands on the durable row. The value is also the
    /// store's idempotency key and the mailbox key, so a retry settles on one
    /// row instead of two. Empty = the Gateway generates one.
    #[serde(default)]
    pub message_id: Option<String>,
    /// ADR-046 `AttachedItem` union the composer carried - uploaded blobs (a
    /// content-hash `documentId` into this Agent's `files/`) and workspace
    /// references (a node-local `absPath`). The `Intent` arm carries them into
    /// whichever execution session takes the turn, so "Add to Chat" reaches the
    /// Agent; the bytes are never copied into the Chat store.
    #[serde(default)]
    pub attached_items: Vec<serde_json::Value>,
    /// One-step send (ADR-044 §4.5): what the human asked this message to do
    /// while the run it addresses is still going. `true` = take effect now and
    /// abort that run; `false` = park it in the session's pending queue
    /// (ADR-099 §5.5.5); absent = let the Runtime resolve it from the turn's
    /// origin, which for a Chat turn means interrupt.
    ///
    /// Forwarded verbatim to the envelope, never resolved here: the ceiling is
    /// the receiver's origin policy, and a Gateway that decided it would put one
    /// rule in two places (and would let this service's version gate a behaviour
    /// the Runtime owns).
    #[serde(default)]
    pub interrupt: Option<bool>,
}

/// Stream an attachment pinned to a durable user_message to its target Runtime.
///
/// Design 27 §4.2.1: the Intent envelope carries attachment ids only — the
/// bytes travel over this node-authenticated HTTP pull, never over MQTT.
/// Authorization mirrors `verify_sender_identity`'s tier discipline: with a
/// node-token store (multi-machine), the token must resolve to the node
/// hosting `target`; without one (local single-machine mode) the boundary is
/// a no-op, same as every other isolation mechanism at that tier. The user
/// service then re-verifies that the durable row addressed to `target`
/// actually pins `attachment_id` — an id the agent was never sent 404s.
async fn download_chat_attachment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((target, session_id, attachment_id, message_id)): Path<(String, String, String, String)>,
) -> Result<Response, ApiError> {
    let token = headers
        .get("x-acowork-node-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let gw = state.gateway_state.read().await;
    if let Some(auth) = gw.mqtt_broker_auth.as_ref() {
        let store = auth
            .node_tokens
            .lock()
            .map_err(|_| ApiError::unauthorized("node token invalid"))?;
        let node_id = store
            .node_id_for_token(token)
            .ok_or_else(|| ApiError::unauthorized("node token invalid"))?;
        let hosted_node = gw
            .installed_agents
            .get(&target)
            .map(|a| a.node_id.as_str())
            .or_else(|| gw.running_agents.get(&target).map(|a| a.node_id.as_str()));
        if hosted_node != Some(node_id.as_str()) {
            return Err(ApiError::forbidden(
                "runtime not hosted by authenticated node",
            ));
        }
    }
    let port = gw
        .user_process
        .as_ref()
        .filter(|p| p.ready)
        .map(|p| p.port)
        .ok_or_else(|| ApiError::service_unavailable("user service unavailable"))?;
    drop(gw);
    let upstream = chat_client::download_message_attachment(
        port,
        &session_id,
        &attachment_id,
        &message_id,
        &target,
    )
    .await
    .map_err(|e| ApiError::not_found(&e))?;
    // Snapshot the pass-through headers before the body stream consumes
    // `upstream`.
    let content_type = upstream
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .cloned();
    let content_length = upstream
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .cloned();
    let content_disposition = upstream
        .headers()
        .get(axum::http::header::CONTENT_DISPOSITION)
        .cloned();
    let mut response = Response::new(Body::from_stream(
        upstream.bytes_stream().map_err(std::io::Error::other),
    ));
    {
        let h = response.headers_mut();
        if let Some(v) = content_type {
            h.insert(axum::http::header::CONTENT_TYPE, v);
        }
        if let Some(v) = content_length {
            h.insert(axum::http::header::CONTENT_LENGTH, v);
        }
        if let Some(v) = content_disposition {
            h.insert(axum::http::header::CONTENT_DISPOSITION, v);
        }
    }
    response.headers_mut().insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

/// `POST /api/intents/chat-message` — a human message in a 1:1
/// user-agent Chat session, the Agent page's default conversation
/// (design 27 §5.4.4). The message is **not** an Intent request: it
/// archives as a `user_message` row and triggers the Agent's execution
/// session in the initiator role, so the turn keeps `ask_user_question`
/// and can pause for the human (§13-13). Delivery rides the Intent
/// transport with `kind = "user_message"`, which also registers the
/// in-flight mailbox entry the fallback sweeper acts on (plan 2a.4).
async fn deliver_chat_message(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::http::auth_middleware::AuthContext>>,
    Json(req): Json<ChatMessageRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // Identity: a chat message is a user action; the token-derived
    // identity is the only truth (D4, same discipline as mentions).
    let verified_user = auth
        .as_ref()
        .map(|axum::extract::Extension(c)| c.effective_user_id().to_string())
        .unwrap_or_default();
    if verified_user.is_empty() || verified_user != req.from_user {
        return Err(ApiError::unauthorized(
            "chat message sender must match the authenticated user",
        ));
    }
    // A workspace reference is a node-local path, not a chat upload: the bytes
    // ride the Intent arm into whichever execution session takes the turn, and
    // the Chat row keeps only the display label for it.
    let attached_items = normalize_attached_items(&req.attached_items)?;
    // A display-only projection for the Chat row (see
    // [`exec_attachment_labels`]). The execution session stays the attachment's
    // only home and the chat records only that something was attached.
    let exec_attachments = exec_attachment_labels(&attached_items);
    // Content gate — the same three proofs the Chat store accepts (§4.2:
    // `body` / `attachments` / `meta.exec_attachments`), computed from what this
    // turn actually carries. A composer may legitimately hand the
    // task a file and say nothing, so a label-only row is content, not an empty
    // send.
    if req.text.trim().is_empty() && req.attachment_ids.is_empty() && exec_attachments.is_empty() {
        return Err(ApiError::bad_request(
            "a chat message needs text or an attachment",
        ));
    }
    // design 27 §4.5: reject a malformed session_config before the durable
    // row is written (same gate as `intent_send`) so a bad suggestion cannot
    // reach the Runtime or cost a message an address it never gets.
    if let Some(sc) = req.session_config.as_ref() {
        validate_session_config(sc)
            .map_err(|e| ApiError::unprocessable_entity(&format!("session_config_invalid: {e}")))?;
    }

    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    let (mqtt, registry) = (
        state.mqtt_gateway_client.clone(),
        state.agent_registry.clone(),
    );
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("chat sessions require the user service"))?;

    // Server-side truth: the session must be this user's 1:1 with one
    // Agent; the agent participant is the only delivery target.
    let session = chat_client::load_session(port, &req.chat_session_id)
        .await
        .map_err(|e| ApiError::not_found(&format!("chat session not loadable: {e}")))?;
    if !session.participants.iter().any(|p| p.id() == req.from_user) {
        return Err(ApiError::forbidden("sender is not a participant"));
    }
    // §5.5.4 answer channel / ADR-106 D6 level 1: whatever this message replies
    // to is read once, server-side, and the same row answers every question
    // asked of it — which agent a group answer belongs to, whether it resolves
    // a live card, whether it addresses a block. Fetching twice would let those
    // answers disagree.
    let replied = if req.in_reply_to.trim().is_empty() {
        None
    } else {
        chat_client::message_by_id(
            port,
            &req.chat_session_id,
            &req.from_user,
            req.in_reply_to.trim(),
        )
        .await
        .ok()
        .flatten()
    };
    // Level 1: a reply to a round's reference row names its execution session and
    // the agent that owns it, so no model has to work out what it was about.
    let addressed = addressed_execution_round(replied.as_ref());
    let target: String = match session.kind.as_str() {
        "user_agent" => session
            .participants
            .iter()
            .map(|p| p.id().to_string())
            .find(|id| id != &req.from_user)
            .ok_or_else(|| ApiError::not_found("no agent participant in this session"))?,
        // Group surfaces reuse this channel ONLY to answer a round's block
        // (D6 level 1), which names its own agent. Plain group messages are
        // archive-only via the chat write entry; @-fan-out goes to
        // `/api/intents/mentions`. A card is not a chat row any more (D8), so
        // nothing else in a group is answerable through here.
        "project_group" | "user_group" => addressed
            .as_ref()
            .map(|(agent, _)| agent.clone())
            .ok_or_else(|| {
                // Which agent answers is not the Gateway's guess: it is the
                // block the human is replying to, or an @-mention. A bare
                // group message has no target, so it fails here rather than
                // picking one.
                ApiError::bad_request(
                    "chat-message in a group replies to an execution_round block only; plain group messages post to /api/chat-sessions/{id}/messages and @-fan-out goes to /api/intents/mentions",
                )
            })?,
        other => {
            return Err(ApiError::bad_request(&format!(
                "chat-message does not target '{other}' sessions"
            )));
        }
    };
    // The addressed session travels only when it belongs to the agent taking
    // this turn. A reference row naming another agent is a different
    // conversation, and explicit addressing is never re-interpreted.
    let addressed_session = addressed
        .filter(|(agent, _)| agent == &target)
        .map(|(_, session)| session);
    let repo = session.repo.clone().unwrap_or_default();

    let picked = req
        .target_session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if mqtt.is_none() || registry.is_none() {
        return Err(ApiError::internal(
            "Gateway MQTT control plane is not available",
        ));
    }

    // 落库先于投递 (§5.1): the durable `user_message` row exists before
    // the Agent may act on it. The Gateway generates the id so the
    // mailbox entry and the write-back share one coordinate. The row is
    // the durable record of a card answer too — resolution is derived
    // from it, never from a second write (§5.5.4).
    //
    // ADR-100: the composer supplies its own id so the bubble it already
    // rendered reconciles with this row (and with the execution session's copy
    // of the same message) instead of duplicating.
    let message_id = match req.message_id.as_deref().map(str::trim) {
        // Absent (or an empty string) = the Chat surface's own path.
        None | Some("") => uuid::Uuid::new_v4().to_string(),
        Some(id) if is_valid_row_id(id) => id.to_string(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "message_id must be 1-64 chars of [A-Za-z0-9_-]",
            ));
        }
    };
    // `attached_items` / `exec_attachments` were normalized above, ahead of
    // the content gate, so the row and the delivery describe one and the
    // same turn.
    let mut meta = serde_json::json!({
        "message_id": message_id,
        "exec_attachments": exec_attachments,
    });
    // ADR-106 D15: a durable row may only name a coordinate that resolves to a
    // row in this log. `replied` is that resolution, read once above. When the
    // human answered a card that is not in the log (cleaned up, or a stale
    // client id), the routing already fell through to a plain turn (§5.5.4: the
    // utterance is never dropped) — the row must then carry no coordinate at
    // all, an origin row D15 always accepts. Recording the dangling id would
    // have the store reject the append and turn a human's plain message into a
    // 5xx, the opposite of "not dropped".
    if replied.is_some() && !req.in_reply_to.trim().is_empty() {
        meta["in_reply_to"] = serde_json::Value::String(req.in_reply_to.trim().to_string());
    }
    // Stored attachment metadata, not the client's word: the store re-reads
    // name / mime / size from this session's `files/` dir. Forwarded so the
    // receiving Chat Router can see what the turn carried (its history window
    // shows the same line for every older row, so the current turn must match).
    let opened = match chat_turn::open(
        port,
        &session,
        chat_turn::Turn {
            session_id: &req.chat_session_id,
            from: &req.from_user,
            to: &target,
            message_id: &message_id,
            body: &req.text,
            meta,
            attachment_ids: req.attachment_ids.clone(),
        },
    )
    .await
    {
        Ok(opened) => opened,
        Err(e) => {
            return Err(ApiError::service_unavailable(&format!(
                "user_message chat row append failed — delivery refused: {e}"
            )));
        }
    };
    let chat_attachments = opened.attachments;

    // The human's row is durable and the turn is addressed. ADR-106 D8: there
    // is no card-answer short-circuit any more — a card is a fact of the round
    // (the projection's `card` field), and answering it writes the execution
    // session directly, not this channel.
    // `attached_items` is the Intent's attachment arm: the workspace
    // references the composer carried ride it into whichever execution session
    // takes the turn.
    // ADR-106 D7: in a 1:1 the first level of the `@` is degenerate, so a session
    // pick arrives as `target_session` — that is level 2. A plain DM message is
    // NOT an address: D6 puts 单聊 at level 5, where the Router may only answer or
    // open new work. `explicit_mention` therefore stays false here, so the
    // deterministic level-3 shortcut never swallows a DM's first "hi".
    let address = DeliveryAddress {
        session: addressed_session.as_deref().or(picked),
        explicit_mention: false,
        // Meaningless beside an address: the human already chose. Carrying both
        // would let the Runtime read "continue exactly this session" and
        // "continue nothing" out of one turn.
        force_new: addressed_session.is_none() && picked.is_none() && req.force_new,
    };
    let mut params = chat_delivery_params(
        &req.text,
        &req.attachment_ids,
        &chat_attachments,
        &session.kind,
        address,
    );
    {
        let object = params.as_object_mut().expect("chat params are an object");
        object.insert(
            "attached_items".to_string(),
            serde_json::json!(attached_items),
        );
    }
    // The agent taking this turn was resolved from this Chat's own roster (1:1:
    // its single agent; group: the agent the replied-to block names), so
    // membership is not assumed here — it is enforced. A human's reply that
    // landed on a non-member would be answered into a surface this Chat does not
    // project, i.e. an answer nobody can read; refuse, the same rule as
    // `dispatch_task`.
    if !session.participants.iter().any(|p| p.id() == target) {
        return Err(ApiError::bad_request(
            "chat-message targets an agent that is not a participant of this session",
        ));
    }
    let chat_grant = chat_grant(&req.chat_session_id, true, Some(true));
    let dreq = delivery::DeliveryRequest {
        aware_users: Vec::new(),
        message_id: message_id.clone(),
        conversation_id: String::new(),
        from_instance: req.from_user.clone(),
        from_session_id: String::new(),
        target_instance: target.clone(),
        action: "chat".to_string(),
        params_json: params.to_string(),
        source_chat_session_id: req.chat_session_id.clone(),
        chat_grant,
        repo: repo.clone(),
        session_config_json: req
            .session_config
            .as_ref()
            .map(|v| v.to_string())
            .unwrap_or_default(),
        kind: "user_message".to_string(),
        in_reply_to: String::new(),
        status: String::new(),
        has_human: Some(true),
        chat_attachment_ids: req.attachment_ids.clone(),
        // ADR-106 D3: this delivery is the row it was written for — the
        // Gateway generated the id, put it in the row and delivers under it, so
        // the declared coordinate and `message_id` are one value.
        chat_row_id: message_id.clone(),
        interrupt: req.interrupt,
    };
    let outcome = state
        .intent_delivery
        .wake_and_deliver(
            &dreq,
            acowork_core::timeout_config::constants::INTENT_DEFAULT,
        )
        .await;
    match outcome {
        Ok(()) => Ok(Json(serde_json::json!({
            "message_id": message_id, "status": "delivered",
        }))),
        Err(e) => Ok(Json(serde_json::json!({
            "message_id": message_id, "status": "failed",
            "error_code": e.code(), "error": e.to_string(),
        }))),
    }
}

#[cfg(test)]
mod chat_append_tests {
    use super::*;

    /// ADR-100: which Runtime-owned chat row closes a pending mailbox
    /// request. Since ADR-106 D12 the router's own answer arrives through this
    /// channel instead of an Intent write-back, so this is the only thing that
    /// keeps §7.1's sweeper from filing a "no answer will arrive" receipt
    /// beside a chat that already read the real answer — and the only
    /// thing that keeps a card's execution-side request id (which is not a chat
    /// row at all) from being mistaken for one.
    #[test]
    fn only_an_echo_that_answers_a_human_row_closes_the_request() {
        let echo = serde_json::json!({
            "message_id": "reply:m-1",
            "in_reply_to": "m-1",
        });
        assert_eq!(
            answered_request("agent_message", &echo).as_deref(),
            Some("m-1"),
            "the router's answer threaded under the human's row"
        );
        let card = serde_json::json!({
            "message_id": "c-1",
            "in_reply_to": "approval-9",
            "interaction": { "kind": "approval", "request_id": "approval-9" },
        });
        assert_eq!(
            answered_request("interaction_request", &card),
            None,
            "a card coordinate is not a chat request"
        );
        let standalone = serde_json::json!({ "message_id": "reply:m-2" });
        assert_eq!(
            answered_request("agent_message", &standalone),
            None,
            "an answer with no request threaded above it closes nothing"
        );
        let blank = serde_json::json!({ "message_id": "n-1", "in_reply_to": "" });
        assert_eq!(answered_request("agent_message", &blank), None);
        assert_eq!(
            answered_request("agent_message", &serde_json::json!({})),
            None
        );
    }

    #[test]
    fn chat_append_kind_whitelist_includes_continuation_echo() {
        // ADR-100 D9: the Runtime writes a continuation echo as a standalone
        // `agent_message` through chat-append. If this kind is dropped from
        // the whitelist the echo silently 422s at the boundary (logged, never
        // fatal) and the chat stops at the abort — the exact regression this
        // guards. Cards / pointers stay accepted; a human-speech `user_message`
        // must never be Runtime-writable.
        assert!(chat_append_kind_allowed("agent_message"));
        assert!(chat_append_kind_allowed("system_notice"));
        assert!(chat_append_kind_allowed("execution_round"));
        assert!(
            !chat_append_kind_allowed("interaction_request"),
            "a card is the round's state, not a chat row (ADR-106 D8)"
        );
        assert!(!chat_append_kind_allowed("user_message"));
        assert!(!chat_append_kind_allowed("intent_request"));
    }

    /// ADR-099: a page over the byte budget loses its OLDEST rows, never its
    /// newest. The Chat Router reads the tail window to decide where a message
    /// belongs, and the message that triggered the turn is the last row of that
    /// window — dropping it from the back would make the router decide without
    /// the thing it is supposed to route.
    #[test]
    fn a_history_page_over_budget_drops_the_oldest_rows_and_stays_chronological() {
        let rows: Vec<serde_json::Value> = (0..6)
            .map(|i| serde_json::json!({ "seq": i, "body": "x".repeat(100) }))
            .collect();
        // Three rows cost well over 350 bytes, six rows over 700.
        let (kept, truncated) = apply_page_budget(Some(&rows), 350);
        assert!(truncated, "rows were dropped, and the reader is told");
        let seqs: Vec<i64> = kept.iter().map(|m| m["seq"].as_i64().unwrap()).collect();
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "the page stays oldest-first on the wire: {seqs:?}"
        );
        assert_eq!(
            *seqs.last().unwrap(),
            5,
            "the newest row survives: {seqs:?}"
        );
        assert!(!seqs.contains(&0), "the oldest row is the one that pays");

        // Fits: nothing dropped, nothing reported as truncated.
        let (all, truncated) = apply_page_budget(Some(&rows), 100_000);
        assert_eq!(all.len(), 6);
        assert!(!truncated);

        // One oversized newest row is still delivered — an empty page would
        // degrade a readable conversation into an unreadable one.
        let big = vec![
            serde_json::json!({ "seq": 0, "body": "small" }),
            serde_json::json!({ "seq": 1, "body": "y".repeat(5_000) }),
        ];
        let (kept, truncated) = apply_page_budget(Some(&big), 100);
        assert_eq!(kept.len(), 1, "the oversized tail row is kept");
        assert_eq!(kept[0]["seq"], 1);
        assert!(truncated, "the older row was dropped, and that is reported");

        // No `messages` array at all is an empty page, not an error.
        assert_eq!(apply_page_budget(None, 100), (Vec::new(), false));
    }

    // ADR-106 D8: the card-answer routing tests are gone with the mechanism.
    // A card is no longer a Chat row, so nothing in this file resolves one or
    // maps a reply text onto an execution-session endpoint.
}

#[cfg(test)]
mod chat_params_tests {
    use super::*;

    /// The Chat Router reads these keys out of `params_json` by name. Both
    /// chat entries build it here now, so this is the one place the wire shape
    /// is decided — and the one place it can be pinned.
    #[test]
    fn the_shared_builder_writes_every_key_the_router_reads() {
        let ids = vec!["att-1".to_string()];
        let stored = vec![ChatAttachmentMeta {
            filename: "report.pdf".into(),
            mime: "application/pdf".into(),
            size: 12_288,
        }];

        let params = chat_delivery_params(
            "look at this",
            &ids,
            &stored,
            "user_agent",
            DeliveryAddress::default(),
        );

        assert_eq!(params["message"], "look at this");
        assert_eq!(params["chat_attachment_ids"][0], "att-1");
        assert_eq!(params["chat_kind"], "user_agent");
        assert_eq!(
            params[CHAT_ATTACHMENTS_PARAM],
            serde_json::json!([
                {"filename": "report.pdf", "mime": "application/pdf", "size": 12_288}
            ]),
            "the stored metadata rides under the shared key, three fields only"
        );
    }

    /// The key is the half of the contract the compiler cannot check: the
    /// Runtime's reader tolerates every wrong shape, so a rename on one side
    /// reads as "this turn carried nothing" instead of failing. Pin the
    /// literal, so changing it is a deliberate two-sided decision.
    #[test]
    fn the_attachment_key_is_the_agreed_wire_name() {
        assert_eq!(CHAT_ATTACHMENTS_PARAM, "chat_attachments");
    }

    /// A turn without files must say so with an empty list, not by omitting
    /// the key or writing `null`: the Runtime reads "absent" and "empty" the
    /// same way, but the two are distinguishable in a captured payload — and
    /// only one of them survives a future `params` round-trip comparison.
    #[test]
    fn a_turn_without_files_still_carries_an_empty_list() {
        let params = chat_delivery_params(
            "just text",
            &[],
            &[],
            "user_group",
            DeliveryAddress::default(),
        );
        assert_eq!(params[CHAT_ATTACHMENTS_PARAM], serde_json::json!([]));
    }

    /// The grant decision, one case at a time. It is a four-line function and
    /// it is the whole difference between an agent-to-agent exchange that
    /// works and one that fails permanently: the surface a responder is handed
    /// is where its turn writes, and a 1:1 Chat has exactly one agent
    /// participant — so handing the counterpart that Chat was a guaranteed
    /// refusal (2026-11-07).
    #[test]
    fn a_peer_request_out_of_a_one_to_one_chat_grants_the_responder_no_surface() {
        let grant = chat_grant("chat-nicholas-sse", false, Some(true));
        assert_eq!(grant.surface, None);
        assert_eq!(
            grant.has_human,
            Some(false),
            "withheld surface and an answerable human must never travel together"
        );
    }

    /// A group `@`, a PM dispatch into a project the target belongs to, and an
    /// ensured agent-agent pair all share one shape: the responder is in the
    /// Chat, so it keeps the surface and the Chat's own human fact.
    #[test]
    fn a_responder_that_belongs_to_the_chat_keeps_it() {
        let grant = chat_grant("chat-project-group", true, Some(true));
        assert_eq!(grant.surface.as_deref(), Some("chat-project-group"));
        assert_eq!(grant.has_human, Some(true));
        // The pair Chat has no human, and that is the honest answer, not a
        // withheld one.
        let pair = chat_grant("chat-sse-pm", true, Some(false));
        assert_eq!(pair.surface.as_deref(), Some("chat-sse-pm"));
        assert_eq!(pair.has_human, Some(false));
    }

    /// No Chat at all is a third case, and it must not read as "withheld":
    /// a cron trigger has no surface AND no answerability claim, which is what
    /// keeps its turn's human-facing tools available (documented cron shape).
    #[test]
    fn a_delivery_with_no_chat_grants_nothing_and_claims_nothing() {
        for blank in ["", "   "] {
            let grant = chat_grant(blank, false, Some(true));
            assert_eq!(grant.surface, None, "a blank Chat id names no surface");
            assert_eq!(
                grant.has_human, None,
                "and asserts nothing about a human — unknown, not absent"
            );
        }
    }

    /// ADR-106 D6 level 1: replying to a block is addressing, so the reference
    /// row must yield both coordinates the delivery needs — the agent to wake
    /// and the session to continue.
    #[test]
    fn a_reply_to_a_reference_row_addresses_that_round() {
        let row = serde_json::json!({
            "kind": acowork_core::intent::chat_kinds::EXECUTION_ROUND,
            "from": "inst-a",
            "meta": {"message_id": "round:r:m-1", "round_id": "r:m-1",
                     "agent_session_id": "s-9", "agent_instance_id": "inst-a"},
        });
        assert_eq!(
            addressed_execution_round(Some(&row)),
            Some(("inst-a".to_string(), "s-9".to_string()))
        );
    }

    /// Everything that is not a reference row resolves to *nothing*, and the
    /// caller then falls to the next rung of the ladder. A decision card is
    /// answered through the §5.5.4 channel; a plain utterance is a quote; a
    /// reference missing either coordinate names no session, because a
    /// half-known address is not an address — delivering on it would put the
    /// human's words in a session nobody chose.
    #[test]
    fn only_a_complete_reference_row_addresses_a_session() {
        let card = serde_json::json!({"kind": "interaction_request",
            "meta": {"agent_session_id": "s-9", "agent_instance_id": "inst-a"}});
        assert_eq!(addressed_execution_round(Some(&card)), None);
        let plain = serde_json::json!({"kind": "user_message", "meta": {"message_id": "m-1"}});
        assert_eq!(addressed_execution_round(Some(&plain)), None);
        let torn = serde_json::json!({"kind": acowork_core::intent::chat_kinds::EXECUTION_ROUND,
            "meta": {"agent_session_id": "", "agent_instance_id": "inst-a"}});
        assert_eq!(addressed_execution_round(Some(&torn)), None);
        assert_eq!(addressed_execution_round(None), None);
    }

    /// The addressed session is the whole difference between "the human pointed
    /// at a round" and "a model guessed one", so its absence must be literal:
    /// an unaddressed turn carries no key at all, and a blank id must not
    /// smuggle in an empty session the Runtime would have to re-parse.
    #[test]
    fn an_addressed_turn_carries_the_session_and_an_unaddressed_one_does_not() {
        let addressed = chat_delivery_params(
            "go on",
            &[],
            &[],
            "user_agent",
            DeliveryAddress {
                session: Some("s-9"),
                ..DeliveryAddress::default()
            },
        );
        assert_eq!(addressed[TARGET_SESSION_PARAM], "s-9");
        let free = chat_delivery_params(
            "go on",
            &[],
            &[],
            "user_agent",
            DeliveryAddress::default(),
        );
        assert!(free.get(TARGET_SESSION_PARAM).is_none());
        let blank = chat_delivery_params(
            "go on",
            &[],
            &[],
            "user_agent",
            DeliveryAddress {
                session: Some("  "),
                ..DeliveryAddress::default()
            },
        );
        assert!(blank.get(TARGET_SESSION_PARAM).is_none());
        // One constant, two sides: the Runtime reads this exact spelling.
        assert_eq!(TARGET_SESSION_PARAM, "target_session_id");
    }

    /// The two routing flags are written only when they are true, and the keys
    /// are read by name across a process boundary the compiler cannot check: a
    /// rename on one side silently disables level 3 (every addressed turn pays an
    /// LLM) or re-enables continuation after the human refused it.
    #[test]
    fn the_routing_flags_are_written_under_the_agreed_keys() {
        let mentioned = chat_delivery_params(
            "go on",
            &[],
            &[],
            "user_agent",
            DeliveryAddress {
                explicit_mention: true,
                ..DeliveryAddress::default()
            },
        );
        assert_eq!(
            mentioned[acowork_core::protocol::EXPLICIT_MENTION_PARAM],
            serde_json::Value::Bool(true)
        );
        assert!(
            mentioned
                .get(acowork_core::protocol::FORCE_NEW_PARAM)
                .is_none()
        );
        let fresh = chat_delivery_params(
            "new thing",
            &[],
            &[],
            "user_agent",
            DeliveryAddress {
                force_new: true,
                ..DeliveryAddress::default()
            },
        );
        assert_eq!(
            fresh[acowork_core::protocol::FORCE_NEW_PARAM],
            serde_json::Value::Bool(true)
        );
        assert!(
            fresh
                .get(acowork_core::protocol::EXPLICIT_MENTION_PARAM)
                .is_none()
        );
        assert_eq!(
            acowork_core::protocol::EXPLICIT_MENTION_PARAM,
            "explicit_mention"
        );
        assert_eq!(acowork_core::protocol::FORCE_NEW_PARAM, "force_new");
    }

    /// ADR-106 D7: the address is refused when the Gateway could not honour it,
    /// and never quietly re-decided. A fan-out may name a session for one agent
    /// while refusing continuation for another — that combination is the whole
    /// point of per-target addressing, so it must pass.
    #[test]
    fn an_address_is_accepted_only_for_targets_this_message_delivers_to() {
        let targets = vec!["a".to_string(), "b".to_string()];
        let mut sessions = std::collections::HashMap::new();
        sessions.insert("a".to_string(), "s-1".to_string());
        assert!(validate_mention_addresses(&sessions, &["b".to_string()], &targets).is_ok());

        // Nothing addressed is the normal case, not an error: it is what keeps
        // the turn on the ladder's lower levels.
        assert!(
            validate_mention_addresses(&std::collections::HashMap::new(), &[], &targets)
                .is_ok()
        );

        // An address for a target this message does not deliver to would be
        // dropped by a lenient server — turning "continue that session" into
        // "guess one".
        let mut stray = std::collections::HashMap::new();
        stray.insert("c".to_string(), "s-9".to_string());
        assert!(validate_mention_addresses(&stray, &[], &targets).is_err());
        assert!(validate_mention_addresses(&sessions, &["c".to_string()], &targets).is_err());

        // A blank session id is not "no address": it names nothing while
        // claiming to name something.
        let mut blank = std::collections::HashMap::new();
        blank.insert("a".to_string(), "  ".to_string());
        assert!(validate_mention_addresses(&blank, &[], &targets).is_err());

        // And the contradiction: an address and a refusal to continue, in one
        // turn. The Runtime would have to pick, which is the guess D6 removes.
        assert!(validate_mention_addresses(&sessions, &["a".to_string()], &targets).is_err());
    }
}
