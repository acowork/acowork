//! Core intent deliver / response / accept / status routes.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::HeaderMap,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::http::routes::{ApiError, AppState};
use crate::service::intent::accept;
use crate::service::intent::chat_client;
use crate::service::intent::delivery;
use crate::service::intent::gate::{permission_denial, validate_repo, validate_session_config};
use crate::service::intent::policy::{aware_users_seed, chat_grant};

use super::common::{
    intent_enforce_permissions, intent_max_conversation_requests, strip_untrusted_brief,
    verify_sender_identity,
};

/// `POST /api/intents` — registered before sibling static paths are merged
/// in [`super::intent_routes`].
pub(super) fn ingress_routes() -> Router<AppState> {
    Router::new().route("/api/intents", post(deliver_intent))
}

/// `/{message_id}` family — must be merged **after** static intent paths
/// (`mentions`, `chat-*`, `project-*`, …) so literals are not captured.
pub(super) fn message_routes() -> Router<AppState> {
    Router::new()
        .route("/api/intents/{message_id}", get(intent_status))
        .route("/api/intents/{message_id}/response", post(deliver_response))
        // The receiving Runtime's acceptance decision — the fact that turns
        // "the broker took the bytes" into "the target could route it".
        .route("/api/intents/{message_id}/accept", post(accept_intent))
}

/// A delivered / failed Intent as returned to the calling Runtime.
#[derive(Debug, Serialize)]
pub struct IntentDeliveryResponse {
    pub message_id: String,
    /// `delivered` | `failed` — the mailbox status at return time.
    pub status: String,
    /// The conversation this request belongs to (design 27 §5.4.5 R4):
    /// either the one the initiator passed or the one the Gateway just
    /// assigned. The initiator copies it into follow-up requests so the
    /// target answers in the same execution session and the budget gate
    /// sees one conversation.
    #[serde(default)]
    pub conversation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Body of `POST /api/intents`. Field set follows design doc 27 §4.2.3
/// (PR-D adds `repo`).
#[derive(Debug, Deserialize)]
pub struct IntentRequest {
    /// The calling Runtime's own instance identity — verified, never
    /// trusted (see module docs).
    pub sender: String,
    #[serde(default)]
    pub sender_session_id: Option<String>,
    /// Target agent instance identity (ADR-073 UUID) — the only
    /// addressable form.
    pub target: String,
    pub action: String,
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub source_chat_session_id: Option<String>,
    /// Source-declared repo (design 27 §4.5.1). Format-validated here; the
    /// target-side authorized-directory boundary is the enforcement point.
    #[serde(default)]
    pub repo: Option<String>,
    /// Initiator's session-config suggestion (design 27 §4.5: model /
    /// reasoning / skills 初值). Shape-checked here (small JSON object of
    /// string values); the responder treats it as a suggestion within its
    /// own allowed set (§13-6). Absent / null = use target defaults.
    #[serde(default)]
    pub session_config: Option<serde_json::Value>,
    /// "request" (default) | "response" (§6.5 R2). Responses are
    /// system-generated — the responder's Runtime posts one at turn
    /// end; `intent_send` never sets this.
    #[serde(default)]
    pub kind: Option<String>,
    /// For a response: the request `message_id` it answers (§4).
    #[serde(default)]
    pub in_reply_to: Option<String>,
    /// For a response: §7.1 outcome (completed | failed | aborted |
    /// timeout). Empty = completed.
    #[serde(default)]
    pub status: Option<String>,
    /// ADR-076 §决策 4 (rev.): the human account that originated the chain
    /// this intent belongs to, declared by the sending Runtime from its own
    /// session context (the initiator of the session it is running, or the
    /// originator it was itself delivered). This is the *source of truth*
    /// for who started the conversation, which the wire otherwise loses:
    /// `sender` is an agent instance, not a human. The Gateway folds it
    /// into the created session's `aware_users` seed so the originating
    /// human can read the agent-to-agent execution even when they are not
    /// on either agent's permission roster. Absent = a purely autonomous
    /// agent-to-agent intent (no human in the chain) — the ACL seed alone
    /// then guarantees visibility.
    #[serde(default)]
    pub on_behalf_of: Option<String>,
    /// Attachment references (ADR-122 §4.3, D11): ids in the user service's
    /// transfer area, whose bytes the sender put there first. Only `id` is
    /// read — every other claim a sender could make about the file is
    /// re-stated by the store after it verified the digest, because a declared
    /// `size`/`sha256` is not a fact until then (ADR-122 §3).
    ///
    /// Absent (an older Runtime) means "no attachments", never a failed
    /// intent; a `kind = "response"` intent may carry the key and it is
    /// ignored (Q4) — the field is already on the envelope, so opening the
    /// response direction later is a pure increment.
    #[serde(default)]
    pub attachments: Vec<IntentAttachmentRef>,
}

/// One attachment an intent *references*. Deliberately one field: the Gateway
/// resolves everything else from the transfer record, so a sender cannot
/// smuggle a different name or size into the receiver's turn.
#[derive(Debug, Clone, Deserialize)]
pub struct IntentAttachmentRef {
    pub id: String,
}

async fn deliver_intent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<IntentRequest>,
) -> Result<Json<IntentDeliveryResponse>, ApiError> {
    let kind = req.kind.clone().unwrap_or_default();
    if kind == "response" {
        // Responses belong on the dedicated route: the request id is a
        // path coordinate there, not a body claim.
        return Err(ApiError::bad_request(
            "responses must be posted to /api/intents/{request_id}/response",
        ));
    }

    let (sender_info, target_info) = {
        let gw = state.gateway_state.read().await;
        let sender = gw
            .installed(&req.sender)
            .ok_or_else(|| {
                ApiError::unauthorized("intent sender is not an installed agent instance")
            })?
            .clone();
        let target = gw
            .resolve_installed_key(&req.target)
            .and_then(|k| gw.installed(&k).cloned())
            .ok_or_else(|| ApiError::bad_request("target agent instance is not installed"))?;
        (sender, target)
    };

    // --- D4: sender identity vs session --------------------------------
    verify_sender_identity(&state, &headers, &req.sender).await?;

    // --- D8: both sides' manifest declarations --------------------------
    if let Some(reason) = permission_denial(&sender_info, &target_info) {
        if intent_enforce_permissions(&state).await {
            return Err(ApiError::forbidden(&format!("intent denied: {reason}")));
        }
        tracing::warn!(
            target: "acowork::gateway::intent",
            sender = %req.sender,
            target_agent = %req.target,
            reason = %reason,
            "intent permission would deny (warn-only mode) — delivering anyway"
        );
    }

    // --- PR-D: repo format check (only when sender-declared) ------------
    let mut repo = match req.repo.as_deref() {
        Some(r) => {
            validate_repo(r).map_err(|e| ApiError::unprocessable_entity(&e))?;
            r.to_string()
        }
        None => String::new(),
    };

    // --- design 27 §4.5: session_config shape check (only when declared) --
    if let Some(sc) = req.session_config.as_ref() {
        validate_session_config(sc)
            .map_err(|e| ApiError::unprocessable_entity(&format!("session_config_invalid: {e}")))?;
    }

    // --- §6.5 R4: conversation is created here if absent, then gated ----
    let conversation_id = match req.conversation_id.as_deref() {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => uuid::Uuid::new_v4().to_string(),
    };
    let max_requests = intent_max_conversation_requests(&state).await;

    // Everything delivery needs lives on AppState as Options (the MQTT
    // plane may still be starting); absence is `delivery_unavailable`.
    let gw = state.gateway_state.read().await;
    let mailbox = gw.intent_mailbox.clone();
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    drop(gw);
    if state.mqtt_gateway_client.is_none() || state.agent_presence.is_none() {
        return Ok(Json(IntentDeliveryResponse {
            message_id: String::new(),
            status: "failed".into(),
            conversation_id: conversation_id.clone(),
            error_code: Some("delivery_unavailable".into()),
            error: Some("Gateway MQTT control plane is not available".into()),
        }));
    }

    let message_id = uuid::Uuid::new_v4().to_string();

    if let Some(mb) = mailbox.as_deref()
        && mb.conversation_request_count(&conversation_id) >= max_requests
    {
        // §6.5 R4: refuse — the conversation has spent its request budget.
        // A receipt is the only durable trace (the request itself never
        // reaches the mailbox, so a retry with the same coordinates is
        // refused the same way).
        write_limit_receipt(user_port, &req, &conversation_id, max_requests).await;
        return Ok(Json(IntentDeliveryResponse {
            message_id,
            status: "failed".into(),
            error_code: Some("conversation_limit_exceeded".into()),
            error: Some(format!(
                "conversation {conversation_id} already has {max_requests} requests (limit)"
            )),
            conversation_id,
        }));
    }

    // --- §6.3 / §4.1: Chat session binding -------------------------------
    // A Chat session is the message's durable address whenever the user
    // service is up: an explicit one (group chat — participants + repo
    // binding are the server-side truth) or an ensured agent-agent pair.
    // No user service (local single-machine mode) degrades to a
    // mailbox-only delivery; the Intent still routes.
    let mut source_chat_session_id = req.source_chat_session_id.clone().unwrap_or_default();
    // §5.5.4 answerability fact for the responder's turn (plan 2b.3):
    // derived from the session we just bound to, never from the sender.
    let mut has_human: Option<bool> = None;
    // Is the TARGET a participant of the Chat above? Decided here, from the
    // server-side roster, because it is the whole difference between a turn
    // that owes this Chat a reference row and one that owes it nothing — and
    // the sender's word on it would be a forgery (§4.1).
    let mut receiver_is_participant = false;
    if let Some(port) = user_port {
        if source_chat_session_id.is_empty() {
            match chat_client::ensure_pair(port, &req.sender, &req.target, "agent_agent").await {
                Ok(s) => {
                    has_human = s.has_human_participant();
                    source_chat_session_id = s.session_id;
                    // The pair session is created for exactly these two agents,
                    // so the target belongs to it by construction. This is the
                    // one agent-to-agent shape where the responder DOES have a
                    // surface: it is a Chat both of them are in, and no human's
                    // 1:1 conversation.
                    receiver_is_participant = true;
                }
                Err(e) => tracing::warn!(
                    error = %e, sender = %req.sender, target = %req.target,
                    "agent-agent pair session unavailable — delivering without chat binding"
                ),
            }
        } else {
            // Server-side authority over an explicit session: participant
            // check + repo injection (§4.1 — the sender cannot forge it).
            match chat_client::load_session(port, &source_chat_session_id).await {
                Ok(session) => {
                    if !session.participants.iter().any(|p| p.id() == req.sender) {
                        return Err(ApiError::forbidden(
                            "intent sender is not a participant of the source chat session",
                        ));
                    }
                    receiver_is_participant =
                        session.participants.iter().any(|p| p.id() == req.target);
                    has_human = session.has_human_participant();
                    if let Some(r) = session.repo.filter(|r| !r.is_empty()) {
                        repo = r;
                    }
                }
                Err(e) => {
                    return Err(ApiError::unprocessable_entity(&format!(
                        "source chat session is not loadable: {e}"
                    )));
                }
            }
        }
    }
    // ADR-106 D3 / design 27 §5.4.5 R2: the origin stays the conversation's
    // durable surface — the mailbox records it, the reply address points at it,
    // the sweeper alerts there, and the initiator reports the dispatch and the
    // receipt into it. What the RESPONDER is granted is a separate decision,
    // and a 1:1 Chat grants its single agent's counterpart nothing: forwarding
    // the Chat id along as if it did is what made every agent-to-agent Intent
    // started from a 1:1 Chat fail with a non-participant write refused inside
    // the responder's own `open_round`.
    let chat_grant = chat_grant(&source_chat_session_id, receiver_is_participant, has_human);

    // ADR-076 §决策 4 (rev.): this handler is the agent-to-agent path —
    // `req.sender` is an agent instance, so the session it creates has no
    // human initiator. Seed the read-only awareness list from both agents'
    // ownership rosters plus the declared originator so at least one human
    // (and, per the "both sides count" rule, the permission guests of both)
    // can read the execution. A response to an existing conversation
    // carries the seed too, but the receiving Runtime only stamps it when
    // it creates a session, so it is inert there.
    // ADR-076 §决策 4 (rev.): resolve the declared originator to a *human*
    // or to nothing. The runtime forwards its session's initiator, which is
    // a human account id for a human-started session but an agent instance
    // id for an agent-started one — and the two are both UUID v4, so only
    // the installed-agent table can tell them apart. An id that resolves to
    // an installed agent is not a human originator: drop it and let the ACL
    // seed carry visibility. Anything else is taken as a human account.
    //
    // Trust assumption (accepted, not enforced): the declared uid is not
    // verified against the user service, and a dishonest agent could name
    // *any* human here. The blast radius is read-only and one-directional
    // — it can only ADD a reader to the session this intent creates, and
    // that session's content is already the joint work of two agents whose
    // owner+guest rosters are seeded in full. It cannot narrow anyone's
    // access, cannot write, and cannot touch pre-existing sessions (the
    // stamp is creation-time, write-once). Reconciling against the account
    // directory is a hardening step, deliberately not taken here: the
    // user-service round-trip would put a new dependency on the delivery
    // hot path for a grant the ACL seed already covers in practice.
    let originator = match req.on_behalf_of.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            let gw = state.gateway_state.read().await;
            if gw.resolve_installed_key(s).is_some() {
                None
            } else {
                Some(s.to_string())
            }
        }
        _ => None,
    };
    let aware_users = aware_users_seed(
        |id| state.ownership.as_ref().and_then(|p| p.get_agent(id)),
        &req.sender,
        &req.target,
        originator.as_deref(),
    );

    // --- ADR-122 §4.3: attachment references -----------------------------
    // Resolved here, before delivery, for two reasons: the receiver's pull has
    // to be authorized by then (the grant lives on the transfer record), and a
    // reference the sender does not own must fail the *send* rather than the
    // receiver's turn. `user_port` is the same handle the Chat binding below
    // uses; without the user service there is no transfer area at all.
    let mut params = req.params;
    if !req.attachments.is_empty() {
        let Some(port) = user_port else {
            return Err(ApiError::service_unavailable(
                "attachment delivery requires the user service",
            ));
        };
        let resolved =
            resolve_intent_attachments(port, &req.sender, &req.target, &req.attachments).await?;
        params.insert(
            acowork_core::protocol::INTENT_ATTACHMENTS_PARAM.to_string(),
            serde_json::to_value(&resolved).unwrap_or_default(),
        );
    }
    let dreq = delivery::DeliveryRequest {
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        from_instance: req.sender.clone(),
        from_session_id: req.sender_session_id.clone().unwrap_or_default(),
        target_instance: req.target.clone(),
        action: req.action.clone(),
        params_json: serde_json::to_string(&serde_json::Value::Object(strip_untrusted_brief(
            params,
        )))
        .unwrap_or_default(),
        source_chat_session_id,
        chat_grant,
        repo,
        session_config_json: req
            .session_config
            .map(|v| v.to_string())
            .unwrap_or_default(),
        kind: "request".to_string(),
        in_reply_to: String::new(),
        status: String::new(),
        has_human,
        chat_attachment_ids: Vec::new(),
        // §5.4.5 R2: a peer request is a private channel between two agents —
        // it writes no Chat row, so the receiver's turn is an *origin* and its
        // reference row says so instead of naming a coordinate no transcript
        // holds.
        chat_row_id: String::new(),
        interrupt: None,
        aware_users,
    };
    let outcome = state
        .intent_delivery
        .wake_and_deliver(
            &dreq,
            acowork_core::timeout_config::constants::INTENT_DEFAULT,
        )
        .await;

    let (status, error_code, error) = match outcome {
        Ok(()) => ("delivered".to_string(), None, None),
        Err(e) => (
            "failed".to_string(),
            Some(e.code().to_string()),
            Some(e.to_string()),
        ),
    };
    Ok(Json(IntentDeliveryResponse {
        message_id,
        status,
        conversation_id,
        error_code,
        error,
    }))
}

/// §6.5 R4 receipt: a `budget_exhausted` notice naming the would-be request
/// id. ADR-106 D1: a limit the chat hit is a system fact, not agent speech,
/// so it rides the notice kind the vocabulary already has (an
/// `intent_response` row is no longer a writable kind at the store boundary).
/// Best-effort — the refusal is already returned to the sender over HTTP; the
/// receipt only matters for a group chat where humans watch.
async fn write_limit_receipt(
    user_port: Option<u16>,
    req: &IntentRequest,
    conversation_id: &str,
    max_requests: u32,
) {
    let (Some(port), Some(session_id)) = (user_port, req.source_chat_session_id.as_deref()) else {
        return;
    };
    if session_id.is_empty() {
        return;
    }
    // No `in_reply_to`: the refused request is a peer request, and since
    // ADR-106 D12 it has no row in the source chat — threading the notice to
    // the request's mailbox id would name a coordinate no transcript holds,
    // which is the defect the Chat write contract now refuses. The receipt is
    // an origin: a limit of the channel, reported where the channel is read.
    let meta = serde_json::json!({
        "message_id": uuid::Uuid::new_v4().to_string(),
        "conversation_id": conversation_id,
        "notice_type": "budget_exhausted",
    });
    let body = format!(
        "Delivery refused: this conversation reached its limit of {max_requests} requests (§6.5 R4)."
    );
    if let Err(e) = chat_client::append_message(
        port,
        session_id,
        &chat_client::AppendMessage {
            from: req.target.clone(),
            to: req.sender.clone(),
            kind: acowork_core::intent::chat_kinds::SYSTEM_NOTICE.to_string(),
            body,
            meta,
            attachment_ids: Vec::new(),
        },
    )
    .await
    {
        tracing::warn!(error = %e, "conversation-limit receipt append failed");
    }
}

// ── Response write-back (design 27 §5.5.1) ──────────────────────────────

/// `POST /api/intents/{message_id}/response` — the responder's Runtime
/// calls this at the end of an intent turn; the Gateway then:
///
/// 1. verifies the caller is the *target* of the recorded request (only
///    the responder may answer — a random instance cannot forge a reply
///    into someone else's conversation);
/// 2. closes the mailbox request against the fallback sweeper;
/// 3. routes a `kind=response` Intent back to the initiator, addressed to
///    the initiator's execution session (`source_agent_session_id`),
///    waking it if needed (§7.1: push, not polling).
///
/// It writes no Chat row (ADR-106 D12). The answer to a peer request is
/// content of the responder's round, and the responder already referenced
/// that round on the chat its turn was accountable to; the Chat Router's own
/// speech is written by the Runtime through `chat-append`, which is where
/// the agent-authorship check belongs. Copying either of them here would put
/// an execution fact in a process that cannot observe it.
///
/// The conversation / chat binding are taken from the mailbox entry —
/// never from the responder's body.
async fn deliver_response(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
    Json(req): Json<IntentRequest>,
) -> Result<Json<IntentDeliveryResponse>, ApiError> {
    // The path is authoritative for what is answered; a mismatching body
    // `in_reply_to` is a producer bug, not a second coordinate.
    let _ = &req.in_reply_to;
    // Identity: the responder stamps itself; verified like a request.
    verify_sender_identity(&state, &headers, &req.sender).await?;

    let gw = state.gateway_state.read().await;
    let mailbox = gw.intent_mailbox.clone();
    let (mqtt, registry) = (
        state.mqtt_gateway_client.clone(),
        state.agent_registry.clone(),
    );
    drop(gw);

    let entry = mailbox
        .as_ref()
        .and_then(|mb| mb.get(&request_id))
        .ok_or_else(|| ApiError::not_found("no recorded request for this response"))?;
    let responder_is_target = {
        let gw = state.gateway_state.read().await;
        gw.resolve_installed_key(&req.sender).as_deref() == Some(entry.to_instance.as_str())
    };
    if !responder_is_target {
        return Err(ApiError::forbidden(
            "only the recorded target of the request may answer it",
        ));
    }

    let response_id = format!("resp-{request_id}");
    let status = req
        .status
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "completed".to_string());

    // §7.1/§13-12: close the request against the fallback sweeper. Nothing
    // here waits on a chat row any more — the responder's own reference row
    // is the durable chat-side fact, written before its turn ran (D3), so a
    // write-back that reaches this point has already landed its evidence.
    if let Some(mb) = mailbox.as_deref() {
        // Write-back closes by the envelope id (the path segment). Warn only
        // on a real miss — already-closed (chat-append closed first) is the
        // happy double-close path, not a failure (ADR-139 P0).
        match mb.mark_answered_for(&request_id, Some(entry.to_instance.as_str())) {
            Ok(outcome) if outcome.is_miss() => {
                tracing::warn!(
                    request_id = %request_id,
                    "deliver_response: mailbox close matched no entry"
                );
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    request_id = %request_id,
                    error = %e,
                    "deliver_response: mailbox close failed"
                );
            }
        }
    }

    // Design 27 §9-8: a PM task response is *relayed*, not pushed — the
    // initiator is the human owner the dispatch was sent on behalf of. The
    // answer's durable home is the responder's round, which the project
    // group's block projects (§9-7: the reply is associated with the dispatch
    // by the conversation id). Nobody is woken here.
    // Same relay semantics for a human-initiated conversation (group-chat
    // mention, §5.1: the response renders for the human, wakes no agent —
    // the initiator is not an installed agent to begin with).
    let initiator_is_agent = {
        let gw = state.gateway_state.read().await;
        gw.resolve_installed_key(&entry.from_instance).is_some()
    };
    if acowork_core::intent::is_task_conversation(&entry.conversation_id) || !initiator_is_agent {
        return Ok(Json(IntentDeliveryResponse {
            message_id: response_id,
            status: "delivered".to_string(),
            conversation_id: entry.conversation_id.clone(),
            error_code: None,
            error: None,
        }));
    }

    if mqtt.is_none() || registry.is_none() {
        return Ok(Json(IntentDeliveryResponse {
            message_id: response_id,
            status: "failed".into(),
            conversation_id: entry.conversation_id.clone(),
            error_code: Some("delivery_unavailable".into()),
            error: Some("Gateway MQTT control plane is not available".into()),
        }));
    }
    // ADR-076 §决策 4 (rev.): seed the awareness list here too, not only on
    // the request path. A response normally re-enters the initiator's
    // existing session (already stamped at creation, so this is inert), but
    // when that session has since been closed `route_intent_session` opens
    // a fresh one under `AgentResponse` — and the invariant says such a
    // session is never a black box. No originator is threaded: the mailbox
    // does not store one, and the ACL union alone guarantees non-emptiness
    // in every deployment where accounts exist.
    let aware_users = aware_users_seed(
        |id| state.ownership.as_ref().and_then(|p| p.get_agent(id)),
        &entry.to_instance,
        &entry.from_instance,
        None,
    );
    let dreq = delivery::DeliveryRequest {
        aware_users,
        message_id: response_id.clone(),
        conversation_id: entry.conversation_id.clone(),
        from_instance: entry.to_instance.clone(),
        // The response is addressed to the initiator's execution session
        // — the request's `from_session_id` is exactly that (D5 envelope).
        from_session_id: entry.from_session_id.clone(),
        target_instance: entry.from_instance.clone(),
        action: req.action.clone(),
        params_json: serde_json::to_string(&serde_json::Value::Object(strip_untrusted_brief(
            req.params,
        )))
        .unwrap_or_default(),
        source_chat_session_id: entry.source_chat_session_id.clone(),
        // The response re-enters the INITIATOR's conversation, and the
        // initiator's membership in that Chat is not re-guessed here: it was
        // verified server-side when the request was accepted (or the pair
        // session was created for the two of them). So the surface is granted
        // — and granting it is what lets the initiator report the receipt in
        // its own Chat, in its own voice, which is the whole human-visible half
        // of an agent-to-agent exchange.
        chat_grant: chat_grant(&entry.source_chat_session_id, true, entry.has_human),
        repo: String::new(),
        session_config_json: String::new(),
        kind: "response".to_string(),
        in_reply_to: request_id,
        status,
        // Same session the request was bound to — reuse its fact.
        has_human: entry.has_human,
        chat_attachment_ids: Vec::new(),
        // A response answers a mailbox request, not a Chat row: the initiator's
        // turn owes no write-back (`TurnOrigin::AgentResponse`) and threads
        // nothing.
        chat_row_id: String::new(),
        interrupt: None,
    };
    let outcome = state
        .intent_delivery
        .wake_and_deliver(
            &dreq,
            acowork_core::timeout_config::constants::INTENT_DEFAULT,
        )
        .await;
    let (out_status, error_code, error) = match outcome {
        Ok(()) => ("delivered".to_string(), None, None),
        Err(e) => (
            "failed".to_string(),
            Some(e.code().to_string()),
            Some(e.to_string()),
        ),
    };
    Ok(Json(IntentDeliveryResponse {
        message_id: response_id,
        status: out_status,
        conversation_id: entry.conversation_id.clone(),
        error_code,
        error,
    }))
}

/// Body of `POST /api/intents/{id}/accept`.
#[derive(Debug, Deserialize)]
struct IntentAcceptRequest {
    /// The reporting instance. Verified like any sender claim (D4): the
    /// value is never adopted from the body, only matched against the
    /// registered identity.
    sender: String,
    /// `true` = routed and handed to a session; `false` = refused.
    accepted: bool,
    /// Refusal reason, verbatim. Ignored when `accepted`.
    #[serde(default)]
    error: String,
}

/// `POST /api/intents/{message_id}/accept` — the target Runtime states
/// whether it took the Intent.
///
/// This closes the gap that stranded the PM task on 2026-11-04: the Gateway
/// could observe its own publish but not the receiver's routing decision, so
/// a Runtime answering `no such column: intent_key` looked delivered and the
/// sender, having no error, never retried.
///
/// Only the recorded target may speak for a message. A rejection is what
/// makes the sender retry, so an unrelated caller must be able neither to
/// fake one nor to overwrite a real one. Recording is the whole job — the
/// handler answers as soon as the fact is stored (and wakes a waiting
/// `task-dispatch`); it never tries to deliver anything itself.
async fn accept_intent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(message_id): Path<String>,
    Json(req): Json<IntentAcceptRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    verify_sender_identity(&state, &headers, &req.sender).await?;

    let mailbox = {
        let gw = state.gateway_state.read().await;
        gw.intent_mailbox.clone()
    };
    let mailbox = mailbox
        .as_ref()
        .ok_or_else(|| ApiError::internal("intent mailbox is not initialised"))?;
    let entry = mailbox
        .get(&message_id)
        .ok_or_else(|| ApiError::not_found("no such intent message id"))?;
    let reporter_is_target = {
        let gw = state.gateway_state.read().await;
        gw.resolve_installed_key(&req.sender).as_deref() == Some(entry.to_instance.as_str())
    };
    if !reporter_is_target {
        return Err(ApiError::forbidden(
            "only the recorded target of the intent may accept or reject it",
        ));
    }

    let acceptance = if req.accepted {
        accept::Acceptance::accepted()
    } else {
        accept::Acceptance::rejected(req.error.trim())
    };
    mailbox
        .record_acceptance(&message_id, &acceptance)
        .map_err(|e| ApiError::internal(&format!("mailbox write failed: {e}")))?;
    // Wakes the dispatch waiting on this id; a receipt nobody waits for
    // (every non-PM intent) is a no-op.
    let woken = accept::notify(&message_id, acceptance.clone());

    tracing::info!(
        message_id = %message_id,
        to = %entry.to_instance,
        status = acceptance.status(),
        woken,
        "intent acceptance recorded"
    );
    Ok(Json(serde_json::json!({
        "message_id": message_id,
        "status": "recorded",
        "accepted": acceptance.accepted,
    })))
}

/// D3 observability: the mailbox truth for one message id.
async fn intent_status(
    State(state): State<AppState>,
    Path(message_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let gw = state.gateway_state.read().await;
    let mailbox = gw
        .intent_mailbox
        .as_ref()
        .ok_or_else(|| ApiError::internal("intent mailbox is not initialised"))?;
    let entry = mailbox
        .get(&message_id)
        .ok_or_else(|| ApiError::not_found("no such intent message id"))?;
    Ok(Json(serde_json::json!({
        "message_id": entry.message_id,
        "from": entry.from_instance,
        "to": entry.to_instance,
        "conversation_id": entry.conversation_id,
        "created_at": entry.created_at,
        "delivered_at": entry.delivered_at,
        "delivered": entry.delivered(),
        // ADR-100: `delivered` alone cannot tell a closed round from one
        // the sweeper still owes a receipt for. A turn composed in the execution
        // view has no Intent write-back, so its answer arrives as a chat row
        // and this is the only place an operator can see the request was
        // really answered.
        "answered": entry.answered(),
        "answered_at": entry.answered_at,
        // The receiving Runtime's acceptance decision, when it reported one
        // (`POST /api/intents/{id}/accept`). `accepted == null` means *no
        // receipt* — a pre-receipt Runtime or one that died before routing —
        // which is not the same as a refusal and must not be read as one.
        "accepted": if entry.acceptance.is_empty() {
            None
        } else {
            Some(!entry.acceptance.is_rejected())
        },
        "accepted_at": entry.acceptance.at,
        "accept_error": entry.acceptance.error,
    })))
}

/// D4 verification. The node token resolves which enrolled machine the
/// caller speaks for; the claimed sender must be online *and* hosted
/// there. Without a node token (local single-machine mode), an online
/// sender claim is accepted — the same no-op boundary every other
/// isolation mechanism keeps at that tier.
/// Resolve the attachment references an intent declared, and authorize the
/// target to pull them (ADR-122 §4.3, D11/D13).
///
/// Two things happen per reference, in this order:
///
/// 1. **Read the record** from the transfer store (as the sender, which is
///    always allowed to read what it created) and check that the sender is its
///    `creator_instance_id`. This is the whole of "an intent may only carry
///    files it uploaded": an id is a uuid a sender could have been given by
///    someone else, and forwarding it unchecked would make the store a
///    confused deputy for whoever handed it over.
/// 2. **Grant the target** read access by appending it to the record. The grant
///    is the authorization the receiver's pull is checked against, so it has to
///    exist before delivery — a grant written after the fact is a race the
///    receiver loses.
///
/// The metadata handed back is the store's, not the sender's (ADR-122 §3:
/// "声明值不当事实"). A reference that does not resolve, or that belongs to
/// another instance, fails the *send* with a message naming the id — the
/// alternative (deliver a reference that will 404 on the pull) turns a
/// send-time bug into a receiver-side mystery.
async fn resolve_intent_attachments(
    user_port: u16,
    sender: &str,
    target: &str,
    refs: &[IntentAttachmentRef],
) -> Result<Vec<acowork_core::protocol::IntentAttachmentMeta>, ApiError> {
    let client = crate::http::proxy::runtime_http_client();
    let base = format!("http://127.0.0.1:{user_port}/internal/transfers");
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        let id = r.id.trim();
        if id.is_empty() {
            return Err(ApiError::bad_request("attachment id must not be empty"));
        }

        let meta = client
            .get(format!("{base}/{id}/meta"))
            .header(crate::http::transfers_api::READER_HEADER, sender)
            .send()
            .await
            .map_err(|e| ApiError::bad_gateway(&format!("transfer store: {e}")))?;
        if meta.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(ApiError::unprocessable_entity(&format!(
                "attachment {id} is not a transfer the sender can read"
            )));
        }
        if !meta.status().is_success() {
            return Err(ApiError::bad_gateway(&format!(
                "transfer store answered {} for attachment {id}",
                meta.status()
            )));
        }
        let record: serde_json::Value = meta
            .json()
            .await
            .map_err(|e| ApiError::bad_gateway(&format!("transfer record: {e}")))?;
        let creator = record
            .get("creator_instance_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if creator != sender {
            return Err(ApiError::forbidden(&format!(
                "attachment {id} was not uploaded by this sender"
            )));
        }

        // Authorize the receiver. Idempotent, so a redelivered intent that
        // resolves the same references twice is harmless.
        let granted = client
            .post(format!("{base}/{id}/grant"))
            .header(crate::http::transfers_api::CREATOR_HEADER, sender)
            .json(&serde_json::json!({ "instance": target }))
            .send()
            .await
            .map_err(|e| ApiError::bad_gateway(&format!("transfer grant: {e}")))?;
        if !granted.status().is_success() {
            return Err(ApiError::bad_gateway(&format!(
                "transfer store refused the grant for attachment {id} ({})",
                granted.status()
            )));
        }

        out.push(acowork_core::protocol::IntentAttachmentMeta {
            id: id.to_string(),
            name: record
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            mime: record
                .get("mime")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            size: record.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
            sha256: record
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod accept_route_tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::service::intent::accept::AcceptanceWaiter;
    use crate::service::intent::mailbox::IntentMailbox;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::sync::Arc;
    use tower::ServiceExt;

    const TARGET: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";

    fn manifest(agent_id: &str) -> acowork_core::AgentManifest {
        let toml = format!(
            "agent_id = \"{agent_id}\"\nversion = \"1.0.0\"\nname = \"Test\"\ndescription = \"d\"\nauthor = \"t\"\nruntime_version = \"0.1.0\"\n"
        );
        acowork_core::AgentManifest::from_toml(&toml).expect("minimal manifest")
    }

    async fn state_with(mailbox: Arc<IntentMailbox>) -> AppState {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-intent-accept-{}",
            std::process::id()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.intent_mailbox = Some(Arc::clone(&mailbox));
        for (instance, agent_id) in [(TARGET, "com.test.target"), (OTHER, "com.test.other")] {
            gw.installed_agents.insert(
                instance.to_string(),
                crate::startup::state::AgentInfo {
                    instance_id: instance.to_string(),
                    agent_id: agent_id.to_string(),
                    version: "1.0.0".to_string(),
                    name: "Test".to_string(),
                    install_path: format!("/tmp/pkg/{agent_id}"),
                    manifest: manifest(agent_id),
                    node_id: "local".to_string(),
                },
            );
        }
        let mut state = AppState::new(
            Arc::new(tokio::sync::RwLock::new(gw)),
            Arc::new(HttpAuth::new(false)),
        );
        // Both instances are asserted online by their own MQTT session; the
        // identity check refuses a sender it cannot attribute.
        let reg = crate::mqtt::agent_registry::new_shared_registry();
        for instance in [TARGET, OTHER] {
            let envelope = acowork_core::mqtt_proto::DataEnvelope {
                gateway_id: String::new(),
                epoch: String::new(),
                version: 1,
                payload: Some(
                    acowork_core::mqtt_proto::data_envelope::Payload::AgentStatus(
                        acowork_core::mqtt_proto::AgentStatus {
                            agent_id: "com.test.target".to_string(),
                            online: true,
                            instance_id: instance.to_string(),
                            node_id: "local".to_string(),
                            state: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady
                                as i32,
                            detail: String::new(),
                        },
                    ),
                ),
            };
            reg.write().await.update_from_mqtt(
                &format!("acowork/agents/{instance}/status"),
                &prost::Message::encode_to_vec(&envelope),
            );
        }
        state.agent_presence = Some(crate::service::agent_presence::new_agent_presence_service(
            reg.clone(),
            None,
        ));
        state.agent_registry = Some(reg);
        state
    }

    fn entry(message_id: &str) -> crate::service::intent::mailbox::MailboxEntry {
        crate::service::intent::mailbox::MailboxEntry {
            message_id: message_id.to_string(),
            conversation_id: String::new(),
            from_instance: "owner".into(),
            from_session_id: String::new(),
            to_instance: TARGET.into(),
            body: "{}".into(),
            created_at: chrono::Utc::now().to_rfc3339(),
            delivered_at: chrono::Utc::now().to_rfc3339(),
            acceptance: Default::default(),
            result_ref: String::new(),
            kind: "task".into(),
            status: String::new(),
            source_chat_session_id: String::new(),
            answered_at: String::new(),
            last_activity_at: String::new(),
            has_human: None,
            chat_row_id: String::new(),
        }
    }

    async fn post(
        state: AppState,
        message_id: &str,
        sender: &str,
        accepted: bool,
        error: &str,
    ) -> StatusCode {
        let body = serde_json::json!({
            "sender": sender,
            "accepted": accepted,
            "error": error,
        });
        let request = Request::builder()
            .method("POST")
            .uri(format!("/api/intents/{message_id}/accept"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        crate::http::intent::intent_routes()
            .with_state(state)
            .oneshot(request)
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn a_rejection_is_recorded_verbatim_and_wakes_the_waiter() {
        let mailbox = Arc::new(IntentMailbox::in_memory());
        let message_id = "msg-rejected";
        mailbox.record(entry(message_id)).unwrap();
        let waiter = AcceptanceWaiter::register(message_id);

        let status = post(
            state_with(Arc::clone(&mailbox)).await,
            message_id,
            TARGET,
            false,
            "no such column: intent_key",
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let stored = mailbox.get(message_id).unwrap();
        assert!(stored.acceptance.is_rejected());
        assert_eq!(stored.acceptance.error, "no such column: intent_key");
        // The publish still happened: acceptance is an extra fact, not a
        // revision of the delivery one.
        assert!(stored.delivered());

        let acceptance = waiter
            .wait(acowork_core::timeout_config::constants::INTENT_ACCEPT)
            .await
            .expect("the waiting dispatch must be woken");
        assert!(!acceptance.accepted);
        assert_eq!(acceptance.error, "no such column: intent_key");
    }

    #[tokio::test]
    async fn only_the_recorded_target_may_speak_for_a_message() {
        let mailbox = Arc::new(IntentMailbox::in_memory());
        let message_id = "msg-forged";
        mailbox.record(entry(message_id)).unwrap();

        let status = post(
            state_with(Arc::clone(&mailbox)).await,
            message_id,
            OTHER,
            false,
            "forced failure",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Neither a forged rejection nor a forged acceptance may land.
        assert!(mailbox.get(message_id).unwrap().acceptance.is_empty());
    }

    #[tokio::test]
    async fn accepting_leaves_no_rejection_reason_behind() {
        let mailbox = Arc::new(IntentMailbox::in_memory());
        let message_id = "msg-accepted";
        mailbox.record(entry(message_id)).unwrap();

        let status = post(
            state_with(Arc::clone(&mailbox)).await,
            message_id,
            TARGET,
            true,
            "stale text from a previous attempt",
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let stored = mailbox.get(message_id).unwrap();
        assert_eq!(stored.acceptance.status, "accepted");
        assert!(stored.acceptance.error.is_empty());
        assert!(!stored.acceptance.at.is_empty());
    }

    #[tokio::test]
    async fn an_unknown_message_id_is_404() {
        let mailbox = Arc::new(IntentMailbox::in_memory());
        let status = post(
            state_with(Arc::clone(&mailbox)).await,
            "msg-never-sent",
            TARGET,
            true,
            "",
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
