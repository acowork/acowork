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

use acowork_core::protocol::{CHAT_ATTACHMENTS_PARAM, ChatAttachmentMeta};

use crate::http::routes::{ApiError, AppState};
use crate::service::chat_page;
use crate::service::group_panel;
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
        .route("/api/intents/address", post(address_message))
        .route("/api/intents/chat-message", post(deliver_chat_message))
        .route(
            "/api/intents/chat-attachments/{target}/{session_id}/{attachment_id}/{message_id}",
            get(download_chat_attachment),
        )
        .route("/api/intents/chat-append", post(chat_append))
        .route("/api/intents/chat-history", get(chat_history_read))
        .route("/api/intents/topic", post(topic_control))
}

/// Body of `POST /api/intents/topic` (ADR-138 D8) — host `topic` tool.
#[derive(Debug, Deserialize)]
pub struct TopicControlRequest {
    pub action: String,
    pub sender: String,
    pub chat_session_id: String,
    /// `panel_root` UUID or human-facing `topic_no` (ADR-138 D9).
    pub topic: String,
    #[serde(default)]
    pub host_row: String,
    #[serde(default)]
    pub participants: Vec<String>,
}

/// `POST /api/intents/topic` — channel for the Runtime `topic` tool.
async fn topic_control(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TopicControlRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    verify_sender_identity(&state, &headers, &req.sender).await?;
    let action = req.action.trim();
    if action != "invite" && action != "conclude" {
        return Err(ApiError::bad_request("action must be invite or conclude"));
    }
    let port = {
        let gw = state.gateway_state.read().await;
        gw.user_process
            .as_ref()
            .filter(|p| p.ready)
            .map(|p| p.port)
            .ok_or_else(|| ApiError::service_unavailable("user service down"))?
    };
    let session = chat_client::load_session(port, &req.chat_session_id)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    if !session.panel_enabled {
        return Err(ApiError::bad_request("panel_enabled is off for this chat"));
    }
    if req.topic.trim().is_empty() {
        return Err(ApiError::bad_request("topic (panel_root or topic_no) required"));
    }
    let root = group_panel::context::resolve_topic_root(
        port,
        &req.chat_session_id,
        &req.sender,
        req.topic.trim(),
    )
    .await
    .ok_or_else(|| ApiError::not_found("topic not found in this chat"))?;
    let enforce = intent_enforce_permissions(&state).await;
    let rows = group_panel::context::topic_rows(port, &req.chat_session_id, &req.sender, &root)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    let before = group_panel::kernel::derive(&rows, &root);
    if !before.opened {
        return Err(ApiError::not_found("topic not found in this chat"));
    }
    if before.host != req.sender {
        return Err(ApiError::forbidden("only the topic host may call topic"));
    }
    if action == "conclude" {
        // Stamp `panel_close` on the host conclusion row so the capsule
        // clears (ADR-138 D8). Prefer an explicit host_row; else the latest
        // host row in this topic. Same-turn conclude is flushed by Runtime
        // after append with host_row = answer_row_id.
        let host_row = if !req.host_row.trim().is_empty() {
            req.host_row.trim().to_string()
        } else {
            before
                .host_row
                .clone()
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "no host row yet — write the conclusion bubble first, then conclude",
                    )
                })?
        };
        let row = rows
            .iter()
            .find(|r| r.message_id == host_row)
            .ok_or_else(|| ApiError::not_found("host_row not found in this topic"))?;
        if row.from != before.host {
            return Err(ApiError::bad_request(
                "host_row must be an agent_message from this topic's host",
            ));
        }
        chat_client::set_message_panel_close(port, &req.chat_session_id, &host_row, &req.sender)
            .await
            .map_err(|e| ApiError::unprocessable_entity(&e))?;
        return Ok(Json(serde_json::json!({
            "ok": true,
            "action": "conclude",
            "panel_root": root,
            "topic_no": before.topic_no,
            "round": before.round,
            "host_row": host_row,
            "panel_close": true,
        })));
    }

    // ── invite ──────────────────────────────────────────────────────────
    let host_row = if !req.host_row.trim().is_empty() {
        req.host_row.trim().to_string()
    } else {
        before
            .host_row
            .clone()
            .ok_or_else(|| ApiError::bad_request("no host row yet — post your opinion first"))?
    };
    let question = rows
        .iter()
        .find(|r| r.message_id == host_row)
        .map(|r| r.body.clone())
        .unwrap_or_default();
    let mut ids = vec![before.host.clone()];
    ids.extend(before.participants.iter().cloned());
    let roster = group_panel::context::roster(
        &state.gateway_state,
        &session,
        enforce,
        &before.host,
        &ids,
    )
    .await;
    let resolve = |raw: &str| -> Option<String> {
        let t = raw.trim();
        if t.is_empty() {
            return None;
        }
        roster
            .iter()
            .find(|e| e.id == t || e.label.eq_ignore_ascii_case(t))
            .map(|e| e.id.clone())
    };
    let targets: Vec<String> = if req.participants.is_empty() {
        before.participants.clone()
    } else {
        let mut out = Vec::new();
        for raw in &req.participants {
            let Some(id) = resolve(raw) else {
                return Err(ApiError::bad_request(&format!(
                    "unknown participant: {raw}"
                )));
            };
            if id == before.host {
                continue;
            }
            if before.participants.iter().any(|p| p == &id) && !out.contains(&id) {
                out.push(id);
            }
        }
        out
    };
    if targets.is_empty() {
        return Err(ApiError::bad_request("no participants to invite"));
    }

    chat_client::set_message_mentions(port, &req.chat_session_id, &host_row, &req.sender, &targets)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;

    let deliveries = group_panel::service::invite_deliveries(
        &state.gateway_state,
        &session,
        enforce,
        &root,
        &before.host,
        &host_row,
        &question,
        &targets,
        before.round.max(1),
        &before.initiator,
        &before.root_body,
        &roster,
        before.topic_no,
    )
    .await;

    let mut results = Vec::new();
    for dreq in deliveries {
        let target = dreq.target_instance.clone();
        match state
            .intent_delivery
            .wake_and_deliver(
                &dreq,
                acowork_core::timeout_config::constants::INTENT_DEFAULT,
            )
            .await
        {
            Ok(_) => results.push(serde_json::json!({
                "target": target,
                "ok": true,
                "message_id": dreq.message_id,
            })),
            Err(e) => results.push(serde_json::json!({
                "target": target,
                "ok": false,
                "error": e.to_string(),
            })),
        }
    }
    Ok(Json(serde_json::json!({
        "ok": true,
        "action": "invite",
        "panel_root": root,
        "topic_no": before.topic_no,
        "host_row": host_row,
        "results": results,
    })))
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
    // them. The rule itself lives in `service::chat_page` because the
    // group-routing judgement (ADR-137) reads the same window.
    let count = q.count.clamp(1, chat_page::MAX_PAGE_COUNT);
    let offset = q.offset;
    let page = chat_client::read_messages(port, &q.session_id, &q.sender, offset, count)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    let (kept, truncated) = chat_page::apply_page_budget(
        page.get("messages").and_then(|v| v.as_array()),
        chat_page::MAX_PAGE_BYTES,
    );
    Ok(Json(serde_json::json!({
        "session_id": q.session_id,
        "offset": offset,
        "count": kept.len(),
        "truncated": truncated,
        "messages": kept,
    })))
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
    // ADR-138 §5.2: an agent row written into a 多 Bot 协作 topic carries the
    // facts the Gateway owns — who it addressed, and whether it concludes the
    // topic — stamped BEFORE the append because they are part of the row, not
    // a later annotation. `None` = this row is not part of a topic, and it is
    // written exactly as it arrived.
    let mut meta = req.meta;
    // The permission view the stamp and the wake planner share — read once.
    let enforce = intent_enforce_permissions(&state).await;
    let panel = if req.kind == acowork_core::intent::chat_kinds::AGENT_MESSAGE
        && session.panel_enabled
    {
        group_panel::service::stamp_agent_row(
            &state.gateway_state,
            port,
            &session,
            enforce,
            &mut meta,
            &writer,
            &req.body,
        )
        .await
    } else {
        None
    };
    chat_client::append_message(
        port,
        &req.chat_session_id,
        &chat_client::AppendMessage {
            from: req.from,
            to: req.to,
            kind: req.kind,
            body: req.body,
            meta,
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
            // ADR-139 P0: close by the chat row coordinate the reply carries
            // (and only this writer's open request), not by comparing
            // `in_reply_to` to a panel/fan-out envelope `message_id`.
            let _ = mb.mark_answered_for(&reply_to, Some(writer.as_str()));
        }
    }
    // ADR-138 §5.2: only now — the row is durable and its mailbox entry closed —
    // does the topic decide what it owes next. A decision that fails costs a
    // wake, never the row: the next row written re-derives the whole topic.
    if let Some(stamped) = panel {
        for dreq in
            group_panel::service::plan_wakes(&state.gateway_state, &session, enforce, &stamped)
                .await
        {
            if let Err(e) = state
                .intent_delivery
                .wake_and_deliver(
                    &dreq,
                    acowork_core::timeout_config::constants::INTENT_DEFAULT,
                )
                .await
            {
                tracing::warn!(
                    chat_session_id = %chat_session_id,
                    topic = %stamped.state.root,
                    target = %dreq.target_instance,
                    message_id = %dreq.message_id,
                    error = %e,
                    "panel: wake delivery failed — the topic waits for the next row"
                );
            }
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
    /// **Empty is meaningful**: the human addressed nobody. With no reply to
    /// a round either, the message is archived and no agent wakes — talking
    /// to a bot in a group requires `@` (or a later in-place re-address).
    #[serde(default)]
    pub targets: Vec<String>,
    /// The message text (already archived as a `user_message` row by
    /// the chat write entry; this endpoint only fans out Intents).
    pub text: String,
    /// ADR-106 D6 level 1: the id of the chat row this message answers. When
    /// that row is an `execution_round` reference, the message is addressed to
    /// the round's agent and the turn never reaches the Chat Router — replying
    /// to a block is addressing, not a guess.
    ///
    /// Empty, or a row that is not a reference, means "not addressed": the
    /// ladder continues at the sender's `@`. A reply to a block therefore
    /// outranks an `@` typed into the same composer — the human pointed at a
    /// specific round of work.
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
    /// ADR-138 D3: the human is asking the topic to conclude. Only the topic's
    /// initiator may set it — anyone else is refused before a row exists — and
    /// the host is the only target, resolved from the topic rather than
    /// declared by the client.
    #[serde(default)]
    pub panel_close: bool,
    /// The topic a `panel_close` names. A topic is identified by its root row,
    /// so the request must say which one: `@host` alone cannot tell two topics
    /// of the same group apart.
    #[serde(default)]
    pub panel_root: String,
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
fn chat_delivery_params(
    text: &str,
    attachment_ids: &[String],
    attachments: &[ChatAttachmentMeta],
    chat_kind: &str,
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
    params
}

/// Replying to a block picks the agent that answers — nothing else.
///
/// The `execution_round` reference row names the agent instance that owns the
/// round, so a reply to that row wakes that agent without asking a model what
/// the human was talking about. The round's **execution session** is
/// deliberately not part of this: the reply is a human message, and a human
/// message goes to the agent's Chat session, which is what decides whether new
/// execution work is opened (ADR-135 §9 — the D6 addressing ladder is retired).
/// Anything that is not a reference row carrying an agent yields `None` and the
/// caller keeps its own path.
///
/// Scope is what makes this safe rather than convenient: the row was read
/// through a participant-checked fetch **inside this chat session**, so a
/// reference cannot be smuggled in from another chat (acceptance 9).
fn replied_round_agent(row: Option<&serde_json::Value>) -> Option<String> {
    let row = row?;
    if row["kind"].as_str() != Some(acowork_core::intent::chat_kinds::EXECUTION_ROUND) {
        return None;
    }
    let agent = row["meta"]["agent_instance_id"]
        .as_str()
        .filter(|s| !s.is_empty())?;
    Some(agent.to_string())
}

/// `POST /api/intents/mentions` — the group-chat send entry (§5): the human
/// utterance is ONE `user_message` row carrying the agents the sender named in
/// its `mentions` field (§5.3.1); each named agent gets its own routed delivery
/// (initiator role, §5.4.5) and opens its own `execution_round` reference row
/// under that row (ADR-106 D12 — the turn's answer is read back through the
/// round's projection, it is not a second chat row). The session's repo binding
/// is injected server-side (§4.1).
///
/// **Un-addressed messages come here too.** `targets: []` with no reply-to-round
/// means the human named nobody: the row is archived and no agent wakes
/// (`routed: "archived"`). Addressing a bot later is
/// [`address_message`] (`POST /api/intents/address`).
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
    // Empty targets archive (no @ / no reply-to-round); addressing later is
    // `POST /api/intents/address`.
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

    // ── Addressing ladder ───────────────────────────────────────────────
    // An explicit @ is the human's own answer to "who handles this". With no
    // @ and no reply-to-round, the message is archive-only: stored, no agent
    // wakes, no error. Talking to a bot later is `POST /api/intents/address`.
    //
    // ADR-106 D6: a reply to a block names the agent from a durable row, so it
    // resolves the target the same way an `@` does — never from a guess.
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
    let replied_agent = replied_round_agent(replied_round.as_ref());
    let enforce = intent_enforce_permissions(&state).await;
    let mut targets: Vec<String> = match &replied_agent {
        // A reply to a round wakes the agent that owns it; which execution
        // session then runs is the chat agent's decision, not this one's.
        Some(agent) => vec![agent.clone()],
        None => req.targets.clone(),
    };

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
    // `mentions` is what the human named (or later re-addressed onto the row).
    // A surface's wait line claims its OWN send only, keyed by the
    // `message_id` returned below and ended by the first row that answers it
    // (ADR-106 D9 / D14).
    let row_id = match req.message_id.as_deref().map(str::trim) {
        None | Some("") => uuid::Uuid::new_v4().to_string(),
        Some(id) if is_valid_row_id(id) => id.to_string(),
        Some(_) => {
            return Err(ApiError::bad_request(
                "message_id must be 1-64 chars of [A-Za-z0-9_-]",
            ));
        }
    };
    // ── ADR-138: 多 Bot 协作 (host — participants) ──────────────────────
    // With the group's switch on, an `@` that names two or more bots opens ONE
    // topic instead of N unrelated replies: the first name hosts, the rest are
    // participants, and only the host is delivered to. That single delivery is
    // the one visible behaviour change of this feature, which is why it sits
    // behind a switch that is off by default (ADR-138 D6) — off, this block is
    // skipped and the loop below is the fan-out it has always been.
    //
    // `host` / `participants` come from the row's own `mentions`
    // (`mentions[0]` hosts), so a topic needs no table and no session field.
    let mut panel: Option<serde_json::Value> = None;
    let mut panel_close = false;
    if req.panel_close {
        // ADR-138 D6: the switch is the whole rollback. With it off there is no
        // topic to conclude — and `chat_append` would not stamp the host's
        // answer either, so a close request here could never be answered. It is
        // refused rather than silently downgraded to a plain message: a request
        // that quietly does something else is worse than one that says no.
        if !session.panel_enabled {
            return Err(ApiError::bad_request(
                "panel collaboration is off for this group",
            ));
        }
        // ADR-138 D3: only the topic's initiator may ask for its conclusion,
        // and the request is refused before any row exists — a stranger's
        // message must never leave a mark on somebody else's topic. The host
        // is read from the topic, not declared by the client: `@host` alone
        // cannot tell two topics of one group apart.
        let root = req.panel_root.trim().to_string();
        if root.is_empty() {
            return Err(ApiError::bad_request("panel_close requires panel_root"));
        }
        let topic = group_panel::context::topic_state(
            port,
            &req.chat_session_id,
            &req.from_user,
            &root,
        )
        .await
        .map_err(|e| ApiError::service_unavailable(&e))?;
        if !topic.opened {
            return Err(ApiError::bad_request(
                "panel_root names no topic of this chat session",
            ));
        }
        if topic.initiator != req.from_user {
            return Err(ApiError::forbidden("only the topic's initiator can close it"));
        }
        // ADR-138 D3: one open request at a time. The host is already answering
        // the first one, so a second click is answered here instead of writing
        // a second request row and waking the host again — this request is the
        // button's whole idempotence.
        if topic.close_requested {
            return Ok(Json(serde_json::json!({
                "message_id": "",
                "routed": "duplicate",
                "results": [],
            })));
        }
        // The roster is read with the HOST as author, not the human: the host
        // is who later names these participants (`stamp_agent_row` scans with
        // the host as author) and `eligible_agents` cuts by "may receive from
        // the author" — a human-author roster could show a name the host can
        // neither deliver to nor match.
        let roster =
            panel_roster(&state, &session, enforce, &topic.host, &topic.participants).await;
        targets = vec![topic.host.clone()];
        let mut panel_obj = serde_json::json!({
            "root": root,
            "role": "host",
            "roster": roster,
            "round": topic.round + 1,
            "rounds_hint": session.panel_rounds_hint,
            "prompt": session.panel_prompt.clone().unwrap_or_default(),
            "close": true,
        });
        if topic.topic_no > 0 {
            panel_obj["topic_no"] = serde_json::json!(topic.topic_no);
        }
        panel = Some(panel_obj);
        panel_close = true;
    } else if session.panel_enabled && targets.len() >= 2 {
        // The roster the host may name is the participants — not itself: it
        // already knows who it is, and `@` is the only addressing there is.
        // Same author rule as the close request above: the host names them,
        // so the host's receive permission is the one that decides the roster.
        let roster = panel_roster(&state, &session, enforce, &targets[0], &targets[1..]).await;
        // ADR-138 D9: allocate the human-facing short code at open.
        let topic_no = chat_client::allocate_topic_no(port, &req.chat_session_id)
            .await
            .map_err(|e| ApiError::service_unavailable(&format!("topic_no allocate failed: {e}")))?;
        panel = Some(serde_json::json!({
            "root": row_id,
            "role": "host",
            "roster": roster,
            "round": 1,
            "rounds_hint": session.panel_rounds_hint,
            "prompt": session.panel_prompt.clone().unwrap_or_default(),
            "close": false,
            "topic_no": topic_no,
        }));
        // The host is the only target; the participants are named by the row
        // and reached by the host's own `@` (ADR-138 D1).
        targets.truncate(1);
    }
    let mut meta = serde_json::json!({
        "message_id": row_id,
        "mentions": req.targets,
        "repo": repo,
        "exec_attachments": exec_attachments,
    });
    if let Some(topic) = panel.as_ref() {
        meta["panel_root"] = topic["root"].clone();
        if let Some(n) = topic.get("topic_no").cloned() {
            meta["topic_no"] = n;
        }
    }
    if panel_close {
        meta["panel_close"] = serde_json::Value::Bool(true);
    }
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
        if !chat_client::may_receive_intent(
            enforce,
            &target_info.manifest.permissions,
            &target_info.manifest.agent_id,
            &target_info.instance_id,
            &req.from_user,
        ) {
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
        // The delivery carries the utterance and nothing about which execution
        // session should run it: that is the receiving chat agent's decision
        // (ADR-135 §9).
        let mut params = chat_delivery_params(
            &req.text,
            &req.attachment_ids,
            &chat_attachments,
            // ADR-138: a topic's opening delivery tells the Runtime which role
            // this turn plays. Both panel values are "a group" to every reader
            // that asks (`is_group_surface`), so the chat session key stays the
            // (agent, group) pair it has always been.
            if panel.is_some() {
                acowork_core::intent::chat_kinds::GROUP_PANEL_HOST
            } else {
                &chat_kind
            },
        );
        // ADR-138 §6.1: the topic's facts ride as data, never parsed back out
        // of the prompt text — roster, round, and whether a conclusion is owed.
        if let Some(topic) = panel.as_ref() {
            params
                .as_object_mut()
                .expect("chat params are an object")
                .insert(
                    acowork_core::intent::chat_kinds::PANEL_PARAM.to_string(),
                    topic.clone(),
                );
        }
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
        "routed": "mentions",
        "results": results,
    })))
}

/// Body of `POST /api/intents/address` — in-place re-address of an existing
/// own `user_message`: patch `meta.mentions` then fan-out without a second bubble.
#[derive(Debug, Deserialize)]
pub struct AddressRequest {
    pub chat_session_id: String,
    pub from_user: String,
    /// The existing `user_message` row to re-address.
    pub message_id: String,
    /// Agent instance ids to union into mentions and deliver to.
    pub targets: Vec<String>,
    #[serde(default)]
    pub interrupt: Option<bool>,
}

/// `POST /api/intents/address` — author later `@`s a bot on an existing own
/// archive-only `user_message`: update `meta.mentions` (TO chip) then deliver
/// under the same `message_id` (no second bubble).
async fn address_message(
    State(state): State<AppState>,
    auth: Option<axum::extract::Extension<crate::http::auth_middleware::AuthContext>>,
    Json(req): Json<AddressRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let verified_user = auth
        .as_ref()
        .map(|axum::extract::Extension(c)| c.effective_user_id().to_string())
        .unwrap_or_default();
    if verified_user.is_empty() || verified_user != req.from_user {
        return Err(ApiError::unauthorized(
            "address sender must match the authenticated user",
        ));
    }
    let message_id = req.message_id.trim();
    if message_id.is_empty() || !is_valid_row_id(message_id) {
        return Err(ApiError::bad_request(
            "message_id must be 1-64 chars of [A-Za-z0-9_-]",
        ));
    }
    let mut targets: Vec<String> = req
        .targets
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    targets.sort();
    targets.dedup();
    if targets.is_empty() {
        return Err(ApiError::bad_request("address requires at least one target"));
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

    let session = chat_client::load_session(port, &req.chat_session_id)
        .await
        .map_err(|e| ApiError::not_found(&format!("chat session not loadable: {e}")))?;
    if !session.participants.iter().any(|p| p.id() == req.from_user) {
        return Err(ApiError::forbidden("address sender is not a participant"));
    }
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

    let updated = chat_client::set_message_mentions(
        port,
        &req.chat_session_id,
        message_id,
        &req.from_user,
        &targets,
    )
    .await
    .map_err(|e| {
        if e.contains("403") || e.contains("not_author") {
            ApiError::forbidden("not_author")
        } else if e.contains("404") || e.contains("not_found") {
            ApiError::not_found("message not found")
        } else if e.contains("422") || e.contains("bad_target") || e.contains("not_user_message") {
            ApiError::unprocessable_entity(&e)
        } else {
            ApiError::service_unavailable(&e)
        }
    })?;

    let text = updated
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let attachment_ids: Vec<String> = updated
        .get("attachments")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| a.get("id").and_then(|v| v.as_str()).map(str::to_string))
                .collect()
        })
        .or_else(|| {
            updated.get("attachment_ids").and_then(|v| {
                serde_json::from_value::<Vec<String>>(v.clone()).ok()
            })
        })
        .unwrap_or_default();
    let chat_attachments = chat_client::attachment_meta_from_row(&updated);
    let chat_kind = session.kind.clone();
    let repo = session.repo.clone().unwrap_or_default();
    let enforce = intent_enforce_permissions(&state).await;
    let row_id = message_id.to_string();

    if mqtt.is_none() || registry.is_none() {
        return Err(ApiError::internal(
            "Gateway MQTT control plane is not available",
        ));
    }

    let mut results = Vec::new();
    for target in &targets {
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
        if !chat_client::may_receive_intent(
            enforce,
            &target_info.manifest.permissions,
            &target_info.manifest.agent_id,
            &target_info.instance_id,
            &req.from_user,
        ) {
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

        let delivery_id = uuid::Uuid::new_v4().to_string();
        let params = chat_delivery_params(&text, &attachment_ids, &chat_attachments, &chat_kind);
        let dreq = delivery::DeliveryRequest {
            aware_users: Vec::new(),
            message_id: delivery_id.clone(),
            conversation_id: String::new(),
            from_instance: req.from_user.clone(),
            from_session_id: String::new(),
            target_instance: target.clone(),
            action: "chat".to_string(),
            params_json: params.to_string(),
            source_chat_session_id: req.chat_session_id.clone(),
            chat_grant: chat_grant(&req.chat_session_id, true, Some(true)),
            repo: repo.clone(),
            session_config_json: String::new(),
            kind: "user_message".to_string(),
            in_reply_to: row_id.clone(),
            status: String::new(),
            has_human: Some(true),
            chat_attachment_ids: attachment_ids.clone(),
            chat_row_id: row_id.clone(),
            interrupt: req.interrupt,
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
                "target": target, "message_id": delivery_id, "status": "delivered",
            }),
            Some((code, error)) => serde_json::json!({
                "target": target, "message_id": delivery_id, "status": "failed",
                "error_code": code, "error": error,
            }),
        });
        if let Some((code, _)) = failed {
            report_delivery_alert(port, &req.chat_session_id, target, &row_id, code).await;
        }
    }

    Ok(Json(serde_json::json!({
        "message_id": row_id,
        "routed": "address",
        "mentions": updated.get("meta").and_then(|m| m.get("mentions")).cloned().unwrap_or(serde_json::json!([])),
        "results": results,
    })))
}

/// The topic's roster as the Runtime's prompt block wants it: `{id, label}` per
/// named agent, in the order they were named.
///
/// One implementation, shared with the wake planner: `group_panel::context::roster`
/// reads the labels (via [`crate::service::intent::eligible_agents`]) and
/// `group_panel::service::roster_json` projects them. A second copy here would be
/// a second answer to "what is this agent called in this group".
async fn panel_roster(
    state: &AppState,
    session: &chat_client::SessionInfo,
    enforce: bool,
    author: &str,
    ids: &[String],
) -> serde_json::Value {
    let roster =
        group_panel::context::roster(&state.gateway_state, session, enforce, author, ids).await;
    group_panel::service::roster_json(&roster)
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
    /// The round block this message answers, as its reference row's
    /// `message_id`. A reply to a reference row wakes the agent that owns the
    /// round (see [`replied_round_agent`]) — it does not pick an execution
    /// session: the message is still a human message and still goes to that
    /// agent's Chat session. Empty = a plain message.
    #[serde(default)]
    pub in_reply_to: String,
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
    // A reply to a round's reference row names the agent that answers, so no
    // model has to work out what the human was talking about. Which execution
    // session runs the turn is not carried: the message is a human message and
    // goes to that agent's Chat session (ADR-135 §9).
    let replied_agent = replied_round_agent(replied.as_ref());
    let target: String = match session.kind.as_str() {
        "user_agent" => session
            .participants
            .iter()
            .map(|p| p.id().to_string())
            .find(|id| id != &req.from_user)
            .ok_or_else(|| ApiError::not_found("no agent participant in this session"))?,
        // Group surfaces reuse this channel ONLY to answer a round's block,
        // which names its own agent. Plain group messages are archive-only via
        // the chat write entry; @-fan-out goes to `/api/intents/mentions`.
        "project_group" | "user_group" => replied_agent.clone().ok_or_else(|| {
            // Which agent answers is not the Gateway's guess: it is the block
            // the human is replying to, or an @-mention. A bare group message
            // has no target, so it fails here rather than picking one.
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
    let repo = session.repo.clone().unwrap_or_default();

    if mqtt.is_none() || registry.is_none() {
        return Err(ApiError::internal(
            "Gateway MQTT control plane is not available",
        ));
    }

    // ADR-138: a human's reply inside a topic stays in that topic. Without
    // this the human's follow-up — and the answer it gets — lands outside the
    // topic: the row carries no `panel_root`, so the transcript draws it loose
    // and `stamp_agent_row` cannot walk it back to a topic. The reply
    // coordinate is the anchor: a round block points back at the row that
    // started its round, which is in the topic.
    //
    // The host keeps hosting: it gets the same facts a round wake carries, so
    // its answer is stamped into the topic and its `@` still reaches the
    // participants. Any other target answers as it always has.
    let mut panel: Option<serde_json::Value> = None;
    if session.panel_enabled && !req.in_reply_to.trim().is_empty() {
        let root = group_panel::context::topic_root_of_reply(
            port,
            &req.chat_session_id,
            &req.from_user,
            req.in_reply_to.trim(),
        )
        .await;
        if let Some(root) = root
            && let Ok(topic) = group_panel::context::topic_state(
                port,
                &req.chat_session_id,
                &req.from_user,
                &root,
            )
            .await
            && topic.opened
            && !topic.closed
            && topic.host == target
        {
            let enforce = intent_enforce_permissions(&state).await;
            let roster =
                panel_roster(&state, &session, enforce, &topic.host, &topic.participants).await;
            let mut panel_obj = serde_json::json!({
                "root": root,
                "role": "host",
                "roster": roster,
                "round": topic.round + 1,
                "rounds_hint": session.panel_rounds_hint,
                "prompt": session.panel_prompt.clone().unwrap_or_default(),
                "close": topic.close_requested,
            });
            if topic.topic_no > 0 {
                panel_obj["topic_no"] = serde_json::json!(topic.topic_no);
            }
            panel = Some(panel_obj);
        }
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
    // ADR-138: the row joins the topic it answers, so the transcript groups it
    // and the answer it gets is stamped back into the same topic.
    if let Some(topic) = panel.as_ref() {
        meta["panel_root"] = topic["root"].clone();
        if let Some(n) = topic.get("topic_no").cloned() {
            meta["topic_no"] = n;
        }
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

    // The human's row is durable and the turn goes to the agent's Chat session,
    // which decides what execution work it opens (ADR-135 §9) — nothing about a
    // target execution session travels on this delivery.
    // `attached_items` is the Intent's attachment arm: the workspace
    // references the composer carried ride it into whichever execution session
    // takes the turn.
    let mut params = chat_delivery_params(
        &req.text,
        &req.attachment_ids,
        &chat_attachments,
        &session.kind,
    );
    {
        let object = params.as_object_mut().expect("chat params are an object");
        object.insert(
            "attached_items".to_string(),
            serde_json::json!(attached_items),
        );
        // ADR-138 §6.1: the topic's facts ride as data — the Runtime reads the
        // root from here to scope this turn's reads to the topic.
        if let Some(topic) = panel.as_ref() {
            object.insert(
                acowork_core::intent::chat_kinds::PANEL_PARAM.to_string(),
                topic.clone(),
            );
        }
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
        let (kept, truncated) = chat_page::apply_page_budget(Some(&rows), 350);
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
        let (all, truncated) = chat_page::apply_page_budget(Some(&rows), 100_000);
        assert_eq!(all.len(), 6);
        assert!(!truncated);

        // One oversized newest row is still delivered — an empty page would
        // degrade a readable conversation into an unreadable one.
        let big = vec![
            serde_json::json!({ "seq": 0, "body": "small" }),
            serde_json::json!({ "seq": 1, "body": "y".repeat(5_000) }),
        ];
        let (kept, truncated) = chat_page::apply_page_budget(Some(&big), 100);
        assert_eq!(kept.len(), 1, "the oversized tail row is kept");
        assert_eq!(kept[0]["seq"], 1);
        assert!(truncated, "the older row was dropped, and that is reported");

        // No `messages` array at all is an empty page, not an error.
        assert_eq!(chat_page::apply_page_budget(None, 100), (Vec::new(), false));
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

        let params = chat_delivery_params("look at this", &ids, &stored, "user_agent");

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
        let params = chat_delivery_params("just text", &[], &[], "user_group");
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

    /// Replying to a block wakes the agent that owns the round — the one fact
    /// the reply carries. Which execution session then runs is the chat agent's
    /// decision, so the round's `agent_session_id` is deliberately not read.
    #[test]
    fn a_reply_to_a_reference_row_wakes_that_agent() {
        let row = serde_json::json!({
            "kind": acowork_core::intent::chat_kinds::EXECUTION_ROUND,
            "from": "inst-a",
            "meta": {"message_id": "round:r:m-1", "round_id": "r:m-1",
                     "agent_session_id": "s-9", "agent_instance_id": "inst-a"},
        });
        assert_eq!(replied_round_agent(Some(&row)), Some("inst-a".to_string()));
        // Everything else resolves to *nothing*: a decision card is answered
        // through the §5.5.4 channel, a plain utterance is a quote, and a
        // reference with no agent names nobody to wake.
        let card = serde_json::json!({"kind": "interaction_request",
            "meta": {"agent_session_id": "s-9", "agent_instance_id": "inst-a"}});
        assert_eq!(replied_round_agent(Some(&card)), None);
        let plain = serde_json::json!({"kind": "user_message", "meta": {"message_id": "m-1"}});
        assert_eq!(replied_round_agent(Some(&plain)), None);
        let torn = serde_json::json!({"kind": acowork_core::intent::chat_kinds::EXECUTION_ROUND,
            "meta": {"agent_session_id": "s-9", "agent_instance_id": ""}});
        assert_eq!(replied_round_agent(Some(&torn)), None);
        assert_eq!(replied_round_agent(None), None);
    }
}
