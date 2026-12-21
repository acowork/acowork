//! Project-group, task-dispatch/close, and review receipt routes.

use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde::Deserialize;

use crate::http::routes::{ApiError, AppState};
use crate::service::intent::chat_client;
use crate::service::intent::chat_turn;
use crate::service::intent::delivery;
use crate::service::intent::policy::chat_grant;

use super::common::{
    intent_enforce_permissions, intent_max_conversation_requests, is_valid_row_id,
    token_presents_node,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/intents/project-group", post(ensure_project_group))
        // Design 27 §8.3: PM member add / remove re-syncs the group's
        // participant set; removal revokes the bound execution sessions.
        .route("/api/intents/project-group/sync", post(sync_project_group))
        // Design 27 §4.4: PM archived the project, so its group chat may now
        // be deleted by its owner — the chat domain cannot see PM's tree.
        .route(
            "/api/intents/project-group/deleted",
            post(mark_project_group_deleted),
        )
        .route("/api/intents/task-dispatch", post(dispatch_task))
        .route("/api/intents/task-close", post(close_task_context))
        // PM human review receipt: notify the creating bot's source session
        // and the assignee's task execution session (same Runtime HTTP path).
        .route("/api/intents/task-review", post(task_review_receipt))
        // Plan §7 G5: a doc review decision writes an owner-chat notice and
        // wakes the proposer's recorded source session (task-review shape).
        .route("/api/intents/doc-review", post(doc_review_receipt))
}

/// Design 27 Phase 2: "PM 创建项目时幂等创建唯一项目群聊" — the PM
/// service calls this after a project is created (or a member joins) so
/// the group chat exists in the chat domain without PM ever speaking to
/// the user service directly. Idempotent on `project_id`; a repeat call
/// with extra participants adds them to the same session.
async fn ensure_project_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ProjectGroupRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    // The caller is a Gateway-managed service, not a user: the node token
    // is the machine credential (same boundary as the runtime-facing
    // intent endpoints; local single-machine mode has no token to present).
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "project group creation requires a valid node token",
        ));
    }
    if req.project_id.trim().is_empty() || req.participants.is_empty() {
        return Err(ApiError::bad_request(
            "project_id and at least one participant are required",
        ));
    }
    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("project groups require the user service"))?;
    let session = chat_client::ensure_group(
        port,
        &req.project_id,
        &req.title,
        &req.participants,
        req.owner.as_deref(),
    )
    .await
    .map_err(|e| ApiError::unprocessable_entity(&e))?;
    Ok(Json(serde_json::json!({
        "session_id": session.session_id,
        "participants": session.participants,
    })))
}

#[derive(Debug, Deserialize)]
struct ProjectGroupRequest {
    project_id: String,
    /// The project title, converged onto the session row by both ensure and
    /// sync. Empty = leave the stored title alone.
    #[serde(default)]
    title: String,
    participants: Vec<String>,
    /// The project's current owner (`Project::owner()`), forwarded to the
    /// user service so the group's ADR-098 governance follows the project.
    #[serde(default)]
    owner: Option<String>,
}

/// `POST /api/intents/project-group/sync` — set the project group's
/// participants to exactly `participants` (design 27 §8.3). Same internal
/// auth as `ensure_project_group` (PM acts with the node token). An empty
/// set is legal here: a project can lose every member.
async fn sync_project_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ProjectGroupRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "project group sync requires a valid node token",
        ));
    }
    if req.project_id.trim().is_empty() {
        return Err(ApiError::bad_request("project_id is required"));
    }
    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("project groups require the user service"))?;
    let session = chat_client::sync_group(
        port,
        &req.project_id,
        &req.participants,
        &req.title,
        req.owner.as_deref(),
    )
    .await
    .map_err(|e| ApiError::unprocessable_entity(&e))?;
    Ok(Json(serde_json::json!({
        "session_id": session.session_id,
        "participants": session.participants,
    })))
}

/// `POST /api/intents/project-group/deleted` — PM archived the project; stamp
/// its group chat so the owner's delete is legal (design 27 §4.4). Same
/// internal-service auth as ensure / sync (PM acts with the node token). The
/// chat is *not* deleted here: the history belongs to its members until a
/// human decides, and PM deleting someone's chat history as a side effect of
/// archiving a project is not a decision this layer gets to make.
async fn mark_project_group_deleted(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "project group deletion requires a valid node token",
        ));
    }
    let project_id = req
        .get("project_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if project_id.is_empty() {
        return Err(ApiError::bad_request("project_id is required"));
    }
    let gw = state.gateway_state.read().await;
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    drop(gw);
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("project groups require the user service"))?;
    let session = chat_client::mark_project_deleted(port, &project_id)
        .await
        .map_err(|e| ApiError::unprocessable_entity(&e))?;
    Ok(Json(serde_json::json!({
        "session_id": session.as_ref().map(|s| s.session_id.clone()),
    })))
}

/// `POST /api/intents/task-dispatch` — PM task dispatch as a group-chat
/// Intent (design 27 §5.4.2 / §9). The task is the execution-context
/// boundary: `conversation_id = "task:{project}:{task}"`, which the
/// receiving Runtime keys its logical session map on (one session chain
/// per task, even inside a shared project group chat). The project group
/// chat is the durable message surface; the repo binding is injected
/// server-side from the session (§9-4).
///
/// Auth is the internal-service boundary (same as
/// `/api/intents/project-group`): the PM service acts for the verified
/// project owner from its own domain data — the Gateway does not
/// re-validate `owner` against PM, mirroring §9-2's trusted-service rule.
#[derive(Debug, Deserialize)]
struct TaskDispatchRequest {
    project_id: String,
    task_id: String,
    /// Target agent instance identity (ADR-073 UUID).
    target_agent: String,
    /// Dispatching human identity (project owner) — the chat row's `from`.
    owner: String,
    /// ADR-076 §决策 4 (rev.): the project's owner (`Project::owner()` =
    /// `owner_id ?? created_by`), used as the execution session's
    /// *initiator* so the owner can write into it. It is deliberately kept
    /// separate from `owner` above: `owner` is the task's creator
    /// (`Task::created_by`) and drives the Chat row's voice (a PM-created
    /// task speaks as the PM — an *assignment*, ADR-106 D15) and the
    /// target's `intent:receive` allowlist check, neither of which should
    /// change. For a human-filed task the two coincide; for an MCP-created
    /// task `created_by` is the PM agent, and without this field the
    /// execution session would be owned by that agent and read-only to the
    /// human who actually runs the project. Absent/blank → falls back to
    /// `owner` (pre-fix behavior).
    #[serde(default)]
    project_owner: Option<String>,
    /// Human-readable dispatch text (task title + description).
    message: String,
    /// Model-facing wake-up playbook (claim → work → submit). Delivered
    /// to the Runtime as an envelope field, injected into the system
    /// block — never written to a chat surface or persisted with the
    /// conversation (see `acowork_core::intent::TurnOrigin::PmTask`).
    #[serde(default)]
    assignment_brief: String,
    /// Project group chat session; ensured idempotently when absent.
    #[serde(default)]
    chat_session_id: Option<String>,
    /// Caller-provided dispatch identity. The PM scanner persists one per
    /// dispatch generation and replays it on every retry, which makes the
    /// whole chain idempotent: the chat row dedupes on `meta.message_id`
    /// (the store's write entry returns `already_written` without
    /// appending) and the mailbox dedupes on the same id (3a), so a
    /// delivery-failure retry can neither pile up rows nor re-burn the
    /// §6.5 R4 budget. Absent → the Gateway mints one (old PM senders get
    /// the pre-idempotency behavior, one row per call, unchanged).
    #[serde(default)]
    message_id: Option<String>,
}

/// The dispatch row's identity: a usable caller-supplied id is reused so
/// retries dedupe at the chat store and the mailbox (see
/// `TaskDispatchRequest::message_id`); an unusable one (absent, blank,
/// separator-bearing) degrades to minting — never an error, the worst case
/// is the old one-row-per-call behavior. The character rule is
/// `is_valid_row_id`'s: this id travels into URL paths (the receiving
/// Runtime posts its acceptance receipt to `/api/intents/{id}/accept`) and
/// into store keys, so a value smuggling `/ ? #` must not be adopted as an
/// identity. PM mints `pm-{uuid}` (39 chars), well inside the 64 cap.
fn dispatch_message_id(supplied: Option<&str>) -> String {
    match supplied.map(str::trim) {
        Some(s) if is_valid_row_id(s) => s.to_string(),
        _ => uuid::Uuid::new_v4().to_string(),
    }
}

/// The meta a dispatch row carries.
///
/// The key set is a storage contract: every key must be a declared field on the
/// user service's `IntentMeta` (undeclared keys are silently dropped at that
/// boundary — design 27 decision 29). `message_id` is stamped by
/// [`chat_turn::open`], which is also the coordinate the delivery is keyed to.
/// `task_id` makes the row the thread's **origin** when the author is an agent
/// (ADR-106 D15) and is the in-chat search key; the task *chip* renders on the
/// block header (D13). `project_id` is deliberately absent: the row already
/// lives in that project's own group chat.
fn dispatch_turn_meta(task_id: &str, conversation_id: &str, repo: &str) -> serde_json::Value {
    serde_json::json!({
        "conversation_id": conversation_id,
        "task_id": task_id,
        "repo": repo,
    })
}

async fn dispatch_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TaskDispatchRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "task dispatch requires a valid internal-service token",
        ));
    }
    if req.project_id.trim().is_empty()
        || req.task_id.trim().is_empty()
        || req.target_agent.trim().is_empty()
        || req.message.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "project_id, task_id, target_agent and message are required",
        ));
    }
    let gw = state.gateway_state.read().await;
    let mailbox = gw.intent_mailbox.clone();
    let user_port = gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port);
    let (mqtt, registry) = (
        state.mqtt_gateway_client.clone(),
        state.agent_registry.clone(),
    );
    drop(gw);
    // §9-3: the group chat is the Intent's source surface — task dispatch
    // has no mailbox-only degradation.
    let port = user_port
        .ok_or_else(|| ApiError::service_unavailable("task dispatch requires the user service"))?;

    // Chat session: the PM-provided one, else the project's group as PM
    // provisioned it. Dispatch never derives a roster — `[creator, target]` was
    // the Gateway guessing at project membership (and made every self-assigned
    // task a 422). Who belongs to a project group is PM's fact, and a
    // 2-identity guess is not a subset of it.
    let chat_session_id = match req.chat_session_id.as_deref() {
        Some(c) if !c.is_empty() => c.to_string(),
        _ => match chat_client::project_group(port, &req.project_id)
            .await
            .map_err(|e| ApiError::service_unavailable(&e))?
        {
            Some(s) => s.session_id,
            // Not the task's failure and not something the Gateway may paper
            // over by creating a group: PM owns provisioning and heals this on
            // its next ensure / boot backfill. Reporting the code lets that
            // owner act; inventing a membership hides the real gap.
            None => {
                return Ok(Json(serde_json::json!({
                    "status": "failed",
                    "error_code": "project_group_missing",
                })));
            }
        },
    };
    let session = chat_client::load_session(port, &chat_session_id)
        .await
        .map_err(|e| ApiError::not_found(&format!("chat session not loadable: {e}")))?;
    let repo = session.repo.clone().unwrap_or_default();

    // A human assignee is never woken: an account id has no Runtime behind it,
    // and `target_not_installed` was the old answer to a perfectly legal
    // assignment. The group-chat sentence below IS the delivery — the same
    // sentence an agent dispatch writes, minus the wake. Which kind the target
    // is comes from the roster the user service types (an id it finds in its
    // account table is `human`), so PM needs no new wire field and every
    // caller of this route gets the behaviour for free. A target the roster
    // does not hold is not evidence of a human, so it falls through to the
    // agent path below and is refused there as `target_not_installed` —
    // right either way: an untyped id has no Runtime, and a row written for
    // someone who is not in the group is a message nobody reads.
    let target_is_human = session
        .participants
        .iter()
        .any(|p| p.id() == req.target_agent && p.is_human());

    if !target_is_human {
        let target_info = {
            let gw = state.gateway_state.read().await;
            gw.resolve_installed_key(&req.target_agent)
                .and_then(|k| gw.installed(&k).cloned())
        };
        let Some(target_info) = target_info else {
            return Ok(Json(serde_json::json!({
                "status": "failed", "error_code": "target_not_installed",
            })));
        };
        if intent_enforce_permissions(&state).await
            && !target_info.manifest.permissions.iter().any(|p| {
                use acowork_core::Permission;
                match p {
                    Permission::IntentReceive(None) => true,
                    Permission::IntentReceive(Some(s)) => {
                        s == &target_info.manifest.agent_id
                            || s == &target_info.instance_id
                            || s == &req.owner
                    }
                    _ => false,
                }
            })
        {
            return Ok(Json(serde_json::json!({
                "status": "failed", "error_code": "not_authorized",
            })));
        }
    }

    // §6.2: the task IS the conversation. Follow-up dispatches on the same
    // task share the conversation (and its §6.5 R4 request budget).
    let conversation_id = acowork_core::intent::task_conversation_id(&req.project_id, &req.task_id);
    // A caller-supplied identity makes retries idempotent end to end (see
    // `TaskDispatchRequest::message_id`); anything unusable falls back to
    // minting.
    let message_id = dispatch_message_id(req.message_id.as_deref());
    let max_requests = intent_max_conversation_requests(&state).await;
    if let Some(mb) = mailbox.as_deref()
        && mb.conversation_request_count(&conversation_id) >= max_requests
    {
        return Ok(Json(serde_json::json!({
            "message_id": message_id,
            "status": "failed",
            "error_code": "conversation_limit_exceeded",
            "conversation_id": conversation_id,
        })));
    }
    // A dispatch is a Chat turn before it is an execution turn (ADR-106 D12
    // rev. 2026-11-06). The project group is where a project's work is read, so
    // "task t-X goes to this agent" is a sentence of that conversation — what the
    // transcript shows, what the search index holds, what the unread count
    // counts — and it is the coordinate the round draws on: the reference row
    // the receiving Runtime appends names THIS row as its trigger (D3), so the
    // block hangs under the message that asked for the work instead of standing
    // alone in the flow.
    //
    // D12's earlier text dropped this row on the grounds that "the message is in
    // the execution session and the projection makes it visible". That held for
    // text visibility and broke everything else: the reference row's
    // `in_reply_to` named a mailbox id (`pm-…`) that no chat holds, so the block
    // had no trigger, the transcript held no sentence, and the projection was
    // the only place the task survived.
    //
    // The voice is `Task::created_by` (`req.owner`) — whoever filed the task is
    // the one speaking — and the row's kind follows from that identity inside
    // [`chat_turn::open`]: a human-filed task speaks as the human, a task the PM
    // agent created speaks as the PM (an *assignment*, ADR-106 D15). `task_id` rides the
    // row as that thread's origin marker and as the search key; the chip itself
    // renders on the block header (D13). The wake-up playbook never rides here —
    // it is the envelope's HIGH-TRUST `assignment_brief` (design 27 §5.4.5).
    //
    // Written before the delivery, because the receiving Runtime's reference row
    // has to name a row that already exists (ADR-106 D15).
    if let Err(e) = chat_turn::open(
        port,
        &session,
        chat_turn::Turn {
            session_id: &chat_session_id,
            from: &req.owner,
            to: &req.target_agent,
            message_id: &message_id,
            body: &req.message,
            meta: dispatch_turn_meta(&req.task_id, &conversation_id, &repo),
            attachment_ids: Vec::new(),
        },
    )
    .await
    {
        return Ok(Json(serde_json::json!({
            "message_id": message_id,
            "status": "failed",
            "error_code": "chat_log_unavailable",
            "error": e,
        })));
    }

    // The human branch ends here: the row above is the whole delivery. There
    // is no mailbox entry, no acceptance receipt and no `target_in_group`
    // refusal to make — nothing is being woken, so nothing can refuse to wake.
    // `delivered` is the same receipt the agent path returns, which is what
    // makes PM stamp `dispatched_at` instead of retrying with backoff.
    if target_is_human {
        tracing::info!(
            task_id = %req.task_id,
            target = %req.target_agent,
            message_id = %message_id,
            "task assigned to a human in the project group chat (no wake)"
        );
        return Ok(Json(serde_json::json!({
            "message_id": message_id,
            "status": "delivered",
            "conversation_id": conversation_id,
            "chat_session_id": chat_session_id,
        })));
    }

    // Registered before the publish, after every early exit above (see the
    // wait below): a warm Runtime can answer within microseconds, and a
    // listener attached afterwards would miss it and degrade a good answer
    // into "no receipt".
    let acceptance_waiter = crate::service::intent::accept::AcceptanceWaiter::register(&message_id);
    // A human-authored dispatch has no relay of its own: the answer's durable
    // home IS the block this group projects for the responder's round (design
    // 27 §9-8 — a task response is relayed, nobody is woken). So membership is
    // not a preference here, it is the condition under which the human will
    // ever see the result. A target outside this roster would run with no
    // surface and answer into nowhere — a working run that produces an
    // invisible answer is worse than a refusal, and it is the black-box entry
    // this platform has already ruled out once. Refuse before the session
    // exists, in the shape PM's dispatcher already treats as retryable.
    let target_in_group = session
        .participants
        .iter()
        .any(|p| p.id() == req.target_agent);
    if !target_in_group {
        return Ok(Json(serde_json::json!({
            "status": "failed",
            "error_code": "target_not_in_project_group",
            "error": format!(
                "target {t} is not a member of the project group {chat}; add it to the \
                 project before dispatching, or the answer will have no surface to be \
                 read from",
                t = req.target_agent,
                chat = chat_session_id,
            ),
        })));
    }
    // Past the last early exit that can refuse a dispatch: from here the
    // delivery needs the control plane that carries it.
    if mqtt.is_none() || registry.is_none() {
        return Err(ApiError::internal(
            "Gateway MQTT control plane is not available",
        ));
    }
    let chat_grant = chat_grant(&chat_session_id, target_in_group, Some(true));
    let dreq = delivery::DeliveryRequest {
        message_id: message_id.clone(),
        conversation_id: conversation_id.clone(),
        // ADR-076 §决策 4 (rev.): the execution session's initiator is the
        // project owner, not the task's creator. A PM-agent-created task has
        // `created_by` = the PM agent; stamping that as the initiator made
        // the session read-only to the human who runs the project. Falling
        // back to `req.owner` (creator) when PM sends no owner preserves the
        // old behavior for a human-filed task, where the two are the same.
        // The Chat row's voice (`chat_turn::open` below) and the target's
        // `intent:receive` check still key off `req.owner` — only the
        // session's write-ownership changes here.
        from_instance: pm_task_initiator(req.project_owner.as_deref(), &req.owner).to_string(),
        from_session_id: String::new(),
        target_instance: req.target_agent.clone(),
        action: "task".to_string(),
        params_json: serde_json::json!({
            "message": req.message,
            "task_id": req.task_id,
            "assignment_brief": req.assignment_brief,
        })
        .to_string(),
        source_chat_session_id: chat_session_id.clone(),
        chat_grant,
        repo,
        session_config_json: String::new(),
        // A human dispatch, not a peer request: `pm_task` keeps the
        // Runtime on initiator semantics (full tool set, human text
        // rendered) while the task key stays the routing contract.
        kind: acowork_core::intent::TurnOrigin::PmTask
            .as_str()
            .to_string(),
        in_reply_to: String::new(),
        status: String::new(),
        // PM dispatch lands in a project group the human owner belongs to: this
        // is the ORIGIN's fact, recorded in the mailbox for the turns that
        // report back into that group. What the responder may ask is carried by
        // `chat_grant` above, and it reads `false` when the target turned out
        // not to be in this group — a card that cannot be written is worse than
        // no card, because the turn parks on it forever.
        has_human: Some(true),
        // PM attachments live in the PM store, not the Chat session's
        // `files/` dir — nothing to pin here (the chat row is written with
        // an empty attachment list too).
        chat_attachment_ids: Vec::new(),
        // ADR-106 D3/D12 rev.: the dispatch row written above IS the coordinate
        // — the delivery is made under its id, so the receiving Runtime threads
        // the round's reference row under the sentence that asked for the work.
        chat_row_id: message_id.clone(),
        interrupt: None,
        // ADR-076 §决策 4 (rev.): no extra awareness list needed — the
        // initiator is now the human project owner (read + write), and every
        // other member of the project reads the session through the bound
        // group chat (the `Members` branch of `is_readable_by`).
        aware_users: Vec::new(),
    };
    let outcome = state
        .intent_delivery
        .wake_and_deliver(
            &dreq,
            acowork_core::timeout_config::constants::INTENT_DEFAULT,
        )
        .await;
    // The publish proves the broker took the bytes — not that the target
    // could route them (the incident: a Runtime whose session-meta store
    // lacked `intent_key` rejected every Intent and the task was stamped
    // delivered anyway, so the PM scanner never retried). Wait for the
    // receiving Runtime's decision, bounded by `INTENT_ACCEPT`:
    //
    //   accepted          → delivered
    //   rejected(reason)  → failed / intent_rejected → PM's existing
    //                       backoff retry takes over, no PM change needed
    //   no receipt (timeout, pre-receipt Runtime) → delivered, as before
    //
    // The waiter was registered before the publish above, so a fast receiver
    // cannot answer before we listen.
    let acceptance = if outcome.is_ok() {
        acceptance_waiter
            .wait(acowork_core::timeout_config::constants::INTENT_ACCEPT)
            .await
    } else {
        None
    };
    let (status, error_code, error) = match outcome {
        Ok(()) => match acceptance {
            Some(a) if !a.accepted => {
                tracing::warn!(
                    task_id = %req.task_id,
                    message_id = %message_id,
                    target = %req.target_agent,
                    reason = %a.error,
                    "target runtime rejected the task dispatch"
                );
                ("failed", Some("intent_rejected".to_string()), Some(a.error))
            }
            _ => ("delivered", None, None),
        },
        Err(e) => ("failed", Some(e.code().to_string()), Some(e.to_string())),
    };
    Ok(Json(serde_json::json!({
        "message_id": message_id,
        "status": status,
        "conversation_id": conversation_id,
        "chat_session_id": chat_session_id,
        "error_code": error_code,
        "error": error,
    })))
}

/// ADR-076 §决策 4 (rev.): compute the read-only awareness seed for an
/// agent-to-agent intent — the human accounts that must be able to read
/// the session the two agents are about to start between themselves.
///
/// The seed is `owner(sender) ∪ guests(sender) ∪ owner(target) ∪
/// guests(target) ∪ {originator}`. The ACL part is what each agent's
/// permission roster already authorizes to *use* that agent, so seeing an
/// execution their agent took part in is not a new grant; the originator is
/// the human who actually started the chain (the wire's `sender` is an
/// agent, so without this the human would be lost). In a deployment with
/// auth enabled every agent has an owner (ownerless rows are adopted into
/// the admin at startup), so the seed is non-empty — which is exactly the
/// invariant this exists to hold: no agent-to-agent session is a black box
/// no human can read.
///
/// A `None`/empty owner or guest is skipped; duplicates collapse; order is
/// sender-first so the list reads predictably in logs.
///
/// Local mode (`agent_owners = None`, no ACL table) yields the originator
/// alone — and with no declared originator, an empty list. That is not the
/// black box this field exists to prevent: local mode reads every session
/// through `SessionScope::Unfiltered` (no account to restrict), so the
/// single local account already sees everything. The plan's "fail-open to
/// the sole local account" is satisfied by the scope tier, not by seeding;
/// this function deliberately does not special-case local mode.
///
/// The Chat a delivery grants its receiver, and what that grant says about
/// human presence (ADR-106 D3's obligation surface; design 27 §5.4.5 R2).
///
/// One decision, two outputs, because the two must never disagree: a turn that
/// may write into a Chat may also park a card there and may block on a human in
/// it, and a turn that may not must not be handed a `has_human` that suggests
/// otherwise — the availability gate reads exactly that fact to decide whether
/// `ask_user_question` is offered at all. A card parked in a Chat the writer
/// cannot write to is the same defect as the reference row that used to be
/// written there: it fails after the session exists and the round is open.
///
/// The grant is withheld on membership alone — the one fact the receiver cannot
/// forge, the Gateway already holds, and the Chat store enforces on the write.
/// An agent that is not a participant of the Chat the message came from has no
/// writable surface in it, so its turn runs agent-to-agent: the answer returns
/// to the initiator, and the initiator reports it in its own Chat, in its own
/// voice, under its own avatar. The responder's execution session is reachable
/// from there as a shortcut, never as a binding — the two sessions belong to
/// two different conversations.
///
/// ADR-076 §决策 4 (rev.): the execution session's initiator for a PM task
/// dispatch — the **project owner** (a human) when PM supplied one, else the
/// task creator. A PM-agent-created task has `created_by` = the PM agent;
/// stamping that as the initiator made the session read-only to the human
/// who runs the project. Preferring `Project::owner()` puts a human at the
/// write gate. The creator remains the Chat row's voice and the
/// `intent:receive` subject (see `TaskDispatchRequest`), which is why this
/// is a separate resolution rather than an overwrite of `owner`.
fn pm_task_initiator<'a>(project_owner: Option<&'a str>, creator: &'a str) -> &'a str {
    project_owner
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(creator)
}

/// `POST /api/intents/task-close` — design 27 §4.1 T2-a, PM-facing twin of
/// `/api/intents/task-dispatch`: a task reached a terminal state
/// (`Done` / `Rejected` / `Cancelled`), so the target agent's logical
/// execution context for that task ends. The Gateway does not know the
/// physical session id (agent-private state, ADR-009) — it forwards the
/// registry key to the target's Runtime, which closes and unmaps it.
/// Idempotent; an unreachable Runtime is reported, not retried (the next
/// dispatch on a dead mapping already self-heals).
#[derive(Debug, Deserialize)]
struct TaskCloseRequest {
    project_id: String,
    task_id: String,
    target_agent: String,
}

async fn close_task_context(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TaskCloseRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "task context close requires a valid internal-service token",
        ));
    }
    if req.project_id.trim().is_empty()
        || req.task_id.trim().is_empty()
        || req.target_agent.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "project_id, task_id and target_agent are required",
        ));
    }
    // The key format is the Runtime's routing contract: `routing_key`
    // yields `conv:task:{project}:{task}` for task-scoped conversations
    // (the same coordinate `dispatch_task` stamps).
    let key = acowork_core::intent::task_routing_key(&req.project_id, &req.task_id);
    let endpoint = {
        let endpoints = state
            .runtime_endpoints
            .as_ref()
            .ok_or_else(|| ApiError::service_unavailable("runtime registry unavailable"))?;
        endpoints.get_endpoint(&req.target_agent).await
    };
    let Some(endpoint) = endpoint else {
        return Ok(Json(serde_json::json!({
            "status": "skipped", "reason": "agent_not_running", "key": key,
        })));
    };
    let client = crate::http::proxy::runtime_http_client();
    let mut request = client
        .post(format!("{}/intent-context/close", endpoint))
        .json(&serde_json::json!({ "key": key }));
    if let Some(token) = crate::http::proxy::resolve_node_token(&state, &req.target_agent).await {
        request = request.header(acowork_core::auth::NODE_TOKEN_HEADER, token);
    }
    match request.send().await {
        Ok(r) if r.status().is_success() => Ok(Json(serde_json::json!({
            "status": "closed", "key": key,
        }))),
        Ok(r) => Ok(Json(serde_json::json!({
            "status": "failed", "key": key,
            "error": format!("runtime answered {}", r.status()),
        }))),
        Err(e) => Ok(Json(serde_json::json!({
            "status": "failed", "key": key, "error": e.to_string(),
        }))),
    }
}

/// `POST /api/intents/task-review` — PM human review receipt.
///
/// One delivery path for every reject (creation gate or submission review):
/// Runtime HTTP message into (1) the creating bot's `source_session_id` and
/// (2) the assignee agent's mapped task execution session. Missing targets
/// are skipped (no source session, agent offline, task never dispatched) —
/// never invent a new execution session for a notification.
#[derive(Debug, Deserialize)]
struct TaskReviewReceiptRequest {
    project_id: String,
    task_id: String,
    /// `"rejected"` | `"approved"` — only rejected wakes today; approved is
    /// accepted for forward compatibility and skipped.
    result: String,
    #[serde(default)]
    review_note: Option<String>,
    /// Agent instance that created the task (`Task.created_by`).
    created_by: String,
    /// Creating bot's planning session (`Task.source_session_id`).
    #[serde(default)]
    source_session_id: Option<String>,
    /// Executing agent (`Task.assignee`). Human / absent → skip.
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

async fn task_review_receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TaskReviewReceiptRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "task review receipt requires a valid internal-service token",
        ));
    }
    if req.project_id.trim().is_empty()
        || req.task_id.trim().is_empty()
        || req.created_by.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "project_id, task_id and created_by are required",
        ));
    }
    let result = match req.result.as_str() {
        "rejected" | "approved" => req.result.as_str(),
        other => {
            return Err(ApiError::bad_request(&format!(
                "result must be approved | rejected, got {other:?}"
            )));
        }
    };
    // Approve-to-start is silent for bots today (dispatch scanner wakes the
    // assignee later). Only reject needs an immediate follow-up turn.
    if result != "rejected" {
        return Ok(Json(serde_json::json!({
            "status": "skipped",
            "reason": "approve_is_silent",
        })));
    }

    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(req.task_id.as_str());
    let note = req
        .review_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let content = match note {
        Some(n) => format!(
            "Task rejected by human reviewer.\nTask: {title} ({tid})\nReason: {n}",
            tid = req.task_id
        ),
        None => format!(
            "Task rejected by human reviewer.\nTask: {title} ({tid})",
            tid = req.task_id
        ),
    };
    let message_id = format!("pm-review-{}", uuid::Uuid::new_v4());

    let creator = deliver_review_to_session(
        &state,
        &req.created_by,
        req.source_session_id.as_deref(),
        &content,
        &message_id,
    )
    .await;
    let assignee = deliver_review_to_assignee(
        &state,
        &req.project_id,
        &req.task_id,
        req.assignee.as_deref(),
        &content,
        &format!("{message_id}-assignee"),
    )
    .await;

    tracing::info!(
        task_id = %req.task_id,
        created_by = %req.created_by,
        source_session = ?req.source_session_id,
        assignee = ?req.assignee,
        creator = %creator,
        assignee_delivery = %assignee,
        "task review receipt delivered"
    );
    Ok(Json(serde_json::json!({
        "status": "ok",
        "creator": creator,
        "assignee": assignee,
        "message_id": message_id,
    })))
}

/// Creator leg: `POST /sessions/{source_session_id}/messages` on the creating
/// bot's Runtime. Skips when session id missing or agent not running.
async fn deliver_review_to_session(
    state: &AppState,
    agent: &str,
    source_session_id: Option<&str>,
    content: &str,
    message_id: &str,
) -> String {
    let Some(sid) = source_session_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return "skipped:no_source_session".into();
    };
    // Human creator — no Runtime.
    if agent == "human" || agent.starts_with("human:") {
        return "skipped:creator_not_agent".into();
    }
    let endpoint = {
        let Some(endpoints) = state.runtime_endpoints.as_ref() else {
            return "skipped:runtime_registry_unavailable".into();
        };
        endpoints.get_endpoint(agent).await
    };
    let Some(endpoint) = endpoint else {
        return "skipped:agent_not_running".into();
    };
    let client = crate::http::proxy::runtime_http_client();
    let mut request = client
        .post(format!("{endpoint}/sessions/{sid}/messages"))
        .json(&serde_json::json!({
            "content": content,
            "message_id": message_id,
        }));
    if let Some(token) = crate::http::proxy::resolve_node_token(state, agent).await {
        request = request.header(acowork_core::auth::NODE_TOKEN_HEADER, token);
    }
    match request.send().await {
        Ok(r) if r.status().is_success() || r.status().as_u16() == 202 => "delivered".into(),
        Ok(r) => format!("failed:runtime_{}", r.status()),
        Err(e) => format!("failed:{e}"),
    }
}

/// Assignee leg: `POST /intent-context/message` with the task routing key.
/// Skips humans and tasks that were never dispatched (no mapping → Runtime
/// returns skipped). Self-assigned tasks still get this leg: the task
/// execution session is distinct from the planning `source_session_id`.
async fn deliver_review_to_assignee(
    state: &AppState,
    project_id: &str,
    task_id: &str,
    assignee: Option<&str>,
    content: &str,
    message_id: &str,
) -> String {
    let Some(assignee) = assignee.map(str::trim).filter(|s| !s.is_empty()) else {
        return "skipped:no_assignee".into();
    };
    if assignee == "human" || assignee.starts_with("human:") {
        return "skipped:assignee_human".into();
    }
    let key = acowork_core::intent::task_routing_key(project_id, task_id);
    let endpoint = {
        let Some(endpoints) = state.runtime_endpoints.as_ref() else {
            return "skipped:runtime_registry_unavailable".into();
        };
        endpoints.get_endpoint(assignee).await
    };
    let Some(endpoint) = endpoint else {
        return "skipped:agent_not_running".into();
    };
    let client = crate::http::proxy::runtime_http_client();
    let mut request = client
        .post(format!("{endpoint}/intent-context/message"))
        .json(&serde_json::json!({
            "key": key,
            "content": content,
            "message_id": message_id,
        }));
    if let Some(token) = crate::http::proxy::resolve_node_token(state, assignee).await {
        request = request.header(acowork_core::auth::NODE_TOKEN_HEADER, token);
    }
    match request.send().await {
        Ok(r) if r.status().is_success() => match r.json::<serde_json::Value>().await {
            Ok(body) => body
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("delivered")
                .to_string(),
            Err(_) => "delivered".into(),
        },
        Ok(r) => format!("failed:runtime_{}", r.status()),
        Err(e) => format!("failed:{e}"),
    }
}

/// `POST /api/intents/doc-review` — plan §7 G5: the review receipt the doc
/// library owes its proposer.
///
/// A `doc_write` that returned `pending_review` + `request_id` left the agent
/// with nothing to wait on: the approval landing produced only
/// `acowork/doc/tree/changed`, a UI event no agent subscribes to. This route
/// does two things:
///
/// 1. **Owner chat notice** — one `system_notice` in the proposer's 1:1 Chat
///    with its owner (human-readable fact; no turn).
/// 2. **Source-session wake** — when `source_session_id` was recorded at
///    submit (`X-MCP-Session`), a Runtime message into that session so the
///    proposer continues the workflow — same delivery as
///    `/api/intents/task-review`. Unlike task review (approve is silent
///    because the dispatch scanner wakes the assignee), **both** approve and
///    reject wake here: there is no scanner for doc proposals.
///
/// Auth is the internal-service boundary (same rule as
/// `/api/intents/task-dispatch`). A target that is not an installed agent
/// answers `skipped`, not `failed` — the review decision is already durable.
#[derive(Debug, Deserialize)]
struct DocReviewReceiptRequest {
    /// The `request_id` the proposer was handed at `doc_write` time — the
    /// correlation key the receipt must carry.
    request_id: String,
    doc_id: String,
    /// Library path of the target document, for the receipt to read as
    /// human-facing text (an agent quotes it back to its owner).
    path: String,
    /// "approved" | "rejected" — the terminal review outcome.
    result: String,
    /// The proposer's agent instance id (`X-MCP-Actor` at submit time).
    submitted_by: String,
    /// Calling execution session recorded at submit (`X-MCP-Session`).
    /// Absent → wake leg skipped (REST / pre-field records).
    #[serde(default)]
    source_session_id: Option<String>,
    /// The reviewing human's display string (`human:xxx`). Audit only — it is
    /// **not** an account id, so it must never become a session's initiator
    /// (that is what made the receipt's session unreadable to everyone).
    #[serde(default)]
    reviewed_by: String,
    #[serde(default)]
    review_note: Option<String>,
}

async fn doc_review_receipt(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<DocReviewReceiptRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !token_presents_node(&state, &headers).await {
        return Err(ApiError::unauthorized(
            "doc review receipt requires a valid internal-service token",
        ));
    }
    if req.request_id.trim().is_empty() || req.submitted_by.trim().is_empty() {
        return Err(ApiError::bad_request(
            "request_id and submitted_by are required",
        ));
    }
    let result = match req.result.as_str() {
        "approved" | "rejected" => req.result.clone(),
        other => {
            return Err(ApiError::bad_request(&format!(
                "result must be approved | rejected, got {other:?}"
            )));
        }
    };

    let target_info = {
        let gw = state.gateway_state.read().await;
        gw.resolve_installed_key(&req.submitted_by)
            .and_then(|k| gw.installed(&k).cloned())
    };
    let Some(_target_info) = target_info else {
        tracing::info!(
            request_id = %req.request_id,
            submitted_by = %req.submitted_by,
            "doc review receipt skipped: proposer is not an installed agent"
        );
        return Ok(Json(serde_json::json!({
            "status": "skipped", "reason": "proposer_not_installed",
        })));
    };

    // ── Wake the proposer's recorded execution session (task-review shape).
    // Never invent a new session: only POST into `source_session_id` when the
    // submit recorded one. The 2026-12-09 defect opened a *fresh* private
    // session stamped to `reviewed_by` — that path stays gone.
    let wake_content = doc_review_wake_content(&req, &result);
    let message_id = format!("doc-review-{}", uuid::Uuid::new_v4());
    let source_delivery = deliver_review_to_session(
        &state,
        &req.submitted_by,
        req.source_session_id.as_deref(),
        &wake_content,
        &message_id,
    )
    .await;

    // ── Owner 1:1 Chat notice (human-readable; no turn).
    let owner = state.ownership.as_ref().and_then(|policy| {
        policy
            .get_agent(&req.submitted_by)
            .and_then(|r| r.owner_user_id)
    });
    let user_port = {
        let gw = state.gateway_state.read().await;
        gw.user_process.as_ref().filter(|p| p.ready).map(|p| p.port)
    };
    let (chat_status, chat_session_id) = match (owner.as_deref(), user_port) {
        (Some(owner), Some(port)) => {
            match chat_client::ensure_pair(port, owner, &req.submitted_by, "user_agent").await {
                Ok(session) => {
                    let row = review_receipt_row(owner, &req, &result);
                    match chat_client::append_message(port, &session.session_id, &row).await {
                        Ok(_) => ("notified".to_string(), Some(session.session_id)),
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                session_id = %session.session_id,
                                request_id = %req.request_id,
                                "doc review receipt append failed"
                            );
                            ("failed".to_string(), Some(session.session_id))
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        request_id = %req.request_id,
                        "doc review receipt: proposer chat unavailable"
                    );
                    ("failed:chat_unavailable".to_string(), None)
                }
            }
        }
        _ => {
            tracing::info!(
                request_id = %req.request_id,
                submitted_by = %req.submitted_by,
                reviewed_by = %req.reviewed_by,
                "doc review receipt: no owner chat to write notice in"
            );
            ("skipped:no_owner_chat".to_string(), None)
        }
    };

    tracing::info!(
        request_id = %req.request_id,
        doc_id = %req.doc_id,
        target = %req.submitted_by,
        reviewed_by = %req.reviewed_by,
        source_session = ?req.source_session_id,
        %result,
        chat_status = %chat_status,
        chat_session_id = ?chat_session_id,
        source_delivery = %source_delivery,
        "doc review receipt delivered"
    );
    Ok(Json(serde_json::json!({
        "status": "ok",
        "chat_status": chat_status,
        "chat_session_id": chat_session_id,
        "source_delivery": source_delivery,
        "message_id": message_id,
    })))
}

/// Runtime-facing wake body for a doc review — facts the proposer needs to
/// resume (`path`, `request_id`, optional note). English, like task-review.
fn doc_review_wake_content(req: &DocReviewReceiptRequest, result: &str) -> String {
    let verdict = if result == "approved" {
        "approved"
    } else {
        "rejected"
    };
    let mut body = format!(
        "Document update request {verdict} by human reviewer.\n\
         Path: {path}\n\
         Request: {rid}",
        path = req.path.trim(),
        rid = req.request_id,
    );
    if let Some(note) = req
        .review_note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        body.push_str(&format!("\nReason: {note}"));
    }
    body
}

/// The chat row a review receipt is.
///
/// `from` is the proposer, not the reviewer: a `system_notice` is written by
/// the system on an agent's behalf and carries no identity constraint, but the
/// writer must still be a participant of the session — the one:one pair holds
/// exactly the proposer and its owner.
///
/// No `in_reply_to`: the proposal was made inside an execution session, never
/// as a chat row, and inventing a coordinate for a row that does not exist is
/// what the write contract refuses (design 31 §5). The library path, the doc
/// id and the request id are in the body because those are what the human
/// needs to act on the line.
fn review_receipt_row(
    owner: &str,
    req: &DocReviewReceiptRequest,
    result: &str,
) -> chat_client::AppendMessage {
    // The row carries FACTS, never a sentence: the verdict is the
    // `notice_type` (two types, one per outcome) and the body is the document
    // path (plus the reviewer's own words, which are already in whatever
    // language they were written in). Each surface renders the verdict in its
    // own language — that is the same rule the addressing cards follow
    // ("the surfaces own the wording"), and it is why the Gateway does not
    // hardcode a sentence here.
    let notice_type = match result {
        "approved" => acowork_core::intent::chat_kinds::DOC_REVIEW_APPROVED,
        _ => acowork_core::intent::chat_kinds::DOC_REVIEW_REJECTED,
    };
    let mut body = req.path.trim().to_string();
    if let Some(note) = req
        .review_note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        body.push_str(&format!(" — {note}"));
    }
    chat_client::AppendMessage {
        from: req.submitted_by.clone(),
        to: owner.to_string(),
        kind: acowork_core::intent::chat_kinds::SYSTEM_NOTICE.to_string(),
        body,
        meta: serde_json::json!({
            "message_id": uuid::Uuid::new_v4().to_string(),
            // One proposal, one terminal outcome: the coordinate is the same
            // one a retried notification would carry.
            "conversation_id": format!("docreq:{}", req.request_id),
            "notice_type": notice_type,
        }),
        attachment_ids: Vec::new(),
    }
}

#[cfg(test)]
mod dispatch_helper_tests {
    use super::*;

    #[test]
    fn dispatch_message_id_reuses_usable_ids_and_mints_otherwise() {
        // The retry-identity contract: a supplied usable id passes through
        // verbatim (it is the dedup key on both the chat store and the
        // mailbox); anything else mints a fresh one, never an error.
        assert_eq!(dispatch_message_id(Some("pm-t-1-gen1")), "pm-t-1-gen1");
        assert_eq!(dispatch_message_id(Some("  spaced  ")), "spaced");
        for bad in [None, Some(""), Some("   ")] {
            let id = dispatch_message_id(bad);
            assert!(!id.is_empty() && id.len() == 36, "minted uuid: {id}");
        }
        // Oversized ids cannot be a dedup key the store will never echo
        // back identically — degrade to minting rather than trust them.
        let huge = "x".repeat(200);
        assert_ne!(dispatch_message_id(Some(&huge)), huge);
        // Two mints differ (a retried mint would defeat idempotency).
        assert_ne!(dispatch_message_id(None), dispatch_message_id(None));
    }

    /// The dispatch row's meta key set is a storage contract two parties read:
    /// the chat store (an undeclared key is silently dropped at that boundary —
    /// design 27 decision 29) and the surfaces. The *kind* and the *voice* are
    /// decided by `chat_turn::open` from the author's identity, and pinned
    /// there; what this pins is the payload.
    #[test]
    fn a_dispatch_row_carries_only_keys_the_store_declares() {
        let meta = dispatch_turn_meta("t-1", "task:p-1:t-1", "git@example/repo.git");
        assert_eq!(meta["conversation_id"], "task:p-1:t-1");
        assert_eq!(
            meta["task_id"], "t-1",
            "the row's origin marker and search key"
        );
        assert_eq!(meta["repo"], "git@example/repo.git");
        assert!(
            meta.get("project_id").is_none(),
            "the row already lives in that project's own group"
        );
        assert!(
            meta.get("assignment_brief").is_none(),
            "a playbook in the chat log is the defect this row must not reintroduce"
        );
    }
}

/// `POST /api/intents/project-group/deleted` — the PM's delete-stamp push
/// (design 27 §4.4). The PM now retries these verdicts within a warm-up
/// window, so the three refusals are contract-relevant, not trivia: 401
/// means "wrong credential" (retrying cannot help), 400 means "malformed
/// body" (never heals), and 503 is exactly the cold-start case the retry
/// window exists to ride out. Pinning all three keeps the retry design
/// honest: a refactor that swaps 503 for a permanent code would silently
/// turn a warm-up miss into a permanently undeletable group chat.
#[cfg(test)]
mod project_group_deleted_route_tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn state(user_ready: bool) -> AppState {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-intent-deleted-{}",
            std::process::id()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        // A configured service token fails closed on callers that present
        // nothing — local no-token mode would skip the check entirely.
        gw.internal_service_token = Some("svc-token".to_string());
        gw.user_process = user_ready.then_some(
            crate::service::lifecycle::user_supervisor::UserProcessState {
                pid: 0,
                port: 1,
                ready: true,
            },
        );
        AppState::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(gw)),
            std::sync::Arc::new(HttpAuth::new(false)),
        )
    }

    async fn post(state: AppState, body: serde_json::Value, bearer: Option<&str>) -> StatusCode {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/intents/project-group/deleted")
            .header("content-type", "application/json");
        if let Some(t) = bearer {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        crate::http::intent::intent_routes()
            .with_state(state)
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn missing_credential_is_401() {
        let status = post(
            state(true),
            serde_json::json!({ "project_id": "p-1" }),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn empty_project_id_is_400() {
        let status = post(
            state(true),
            serde_json::json!({ "project_id": "  " }),
            Some("svc-token"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn user_service_not_ready_is_503() {
        let status = post(
            state(false),
            serde_json::json!({ "project_id": "p-1" }),
            Some("svc-token"),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
}

/// A task assigned to a **human** is a sentence in the project group chat and
/// nothing else — an account id has no Runtime to wake. Before this, the
/// Gateway answered `target_not_installed` (an account is not in the agent
/// directory), PM recorded it as `dispatch_error` and the Desktop showed
/// "派发失败" for a perfectly legal assignment.
///
/// The whole branch is exercised here because the decision is one boolean over
/// the roster's typed participants, and the two shapes that must NOT change
/// (an agent target still needs to be installed, an unknown id is still
#[cfg(test)]
mod task_dispatch_human_tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    /// The project group's roster: one agent (the PM that files tasks), one
    /// human member, and an agent that is a member but not installed here.
    const ROSTER: &str = r#"{
        "session_id": "cs-h",
        "kind": "project_group",
        "participants": [
            {"id": "pm-agent", "identity": "agent"},
            {"id": "u-dana", "identity": "human"},
            {"id": "agent-gone", "identity": "agent"}
        ]
    }"#;

    /// A stub user service: serves the roster and records every appended row.
    async fn state() -> (AppState, Arc<Mutex<Vec<serde_json::Value>>>) {
        let rows: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&rows);
        let app = axum::Router::new()
            .route(
                "/internal/chat-sessions/{sid}",
                axum::routing::get(|| async move {
                    (
                        StatusCode::OK,
                        [("content-type", "application/json")],
                        ROSTER,
                    )
                        .into_response()
                }),
            )
            .route(
                "/internal/chat-sessions/messages",
                axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                    let sink = Arc::clone(&sink);
                    async move {
                        sink.lock().unwrap().push(body);
                        axum::Json(serde_json::json!([])).into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-dispatch-human-{}",
            std::process::id()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.internal_service_token = Some("svc-token".to_string());
        gw.user_process = Some(
            crate::service::lifecycle::user_supervisor::UserProcessState {
                pid: 0,
                port,
                ready: true,
            },
        );
        (
            AppState::new(
                Arc::new(tokio::sync::RwLock::new(gw)),
                Arc::new(HttpAuth::new(false)),
            ),
            rows,
        )
    }

    async fn dispatch(state: AppState, target: &str) -> (StatusCode, serde_json::Value) {
        let body = serde_json::json!({
            "project_id": "p-1",
            "task_id": "t-1",
            "target_agent": target,
            "owner": "pm-agent",
            "project_owner": "u-owner",
            "message": "## 背景\n把这页做出来",
            "assignment_brief": "claim → work → submit",
            "chat_session_id": "cs-h",
            "message_id": "pm-human-1",
        });
        let resp = crate::http::intent::intent_routes()
            .with_state(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intents/task-dispatch")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer svc-token")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    /// A stub user service that knows one project group and counts every
    /// attempt to create one. Dispatch must resolve the group through the
    /// project id and never post a roster of its own.
    async fn grouped_state() -> (
        AppState,
        Arc<Mutex<Vec<serde_json::Value>>>,
        Arc<Mutex<usize>>,
    ) {
        let rows: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let creates: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
        let sink = Arc::clone(&rows);
        let created = Arc::clone(&creates);
        let app = axum::Router::new()
            // The read dispatch uses: the project's group, by project id.
            .route(
                "/internal/chat-sessions/group/{project_id}",
                axum::routing::get(|axum::extract::Path(pid): axum::extract::Path<String>| async move {
                    if pid == "p-1" {
                        (StatusCode::OK, axum::Json(serde_json::from_str::<serde_json::Value>(ROSTER).unwrap())).into_response()
                    } else {
                        (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({"error": "no group"}))).into_response()
                    }
                }),
            )
            // The write dispatch must NOT use. Counted, so a regression is a
            // failed assertion instead of a silent second authority.
            .route(
                "/internal/chat-sessions/group",
                axum::routing::post(move || {
                    let created = Arc::clone(&created);
                    async move {
                        *created.lock().unwrap() += 1;
                        (StatusCode::UNPROCESSABLE_ENTITY, axum::Json(serde_json::json!({"error": "duplicate participant id in session membership"}))).into_response()
                    }
                }),
            )
            .route(
                "/internal/chat-sessions/{sid}",
                axum::routing::get(|| async move {
                    (StatusCode::OK, [("content-type", "application/json")], ROSTER).into_response()
                }),
            )
            .route(
                "/internal/chat-sessions/messages",
                axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                    let sink = Arc::clone(&sink);
                    async move {
                        sink.lock().unwrap().push(body);
                        axum::Json(serde_json::json!([])).into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-dispatch-group-{}",
            std::process::id()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.internal_service_token = Some("svc-token".to_string());
        gw.user_process = Some(
            crate::service::lifecycle::user_supervisor::UserProcessState {
                pid: 0,
                port,
                ready: true,
            },
        );
        (
            AppState::new(
                Arc::new(tokio::sync::RwLock::new(gw)),
                Arc::new(HttpAuth::new(false)),
            ),
            rows,
            creates,
        )
    }

    /// Dispatch with no `chat_session_id`: the group is resolved from the
    /// project id. Two cases, both regressions of the same bug — a
    /// self-assigned task (`owner == target_agent`) used to be a deterministic
    /// 422 because the Gateway sent `[owner, target]` as the group roster, and
    /// an unknown project used to get a two-member group invented for it.
    #[tokio::test]
    async fn dispatch_resolves_the_project_group_and_never_creates_one() {
        let (state, rows, creates) = grouped_state().await;
        let body = serde_json::json!({
            "project_id": "p-1",
            "task_id": "t-1",
            "target_agent": "u-dana",
            "owner": "u-dana",
            "project_owner": "u-dana",
            "message": "do the thing",
            "assignment_brief": "",
            "message_id": "pm-self-1",
        });
        let resp = crate::http::intent::intent_routes()
            .with_state(state.clone())
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intents/task-dispatch")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer svc-token")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "self dispatch: {body}");
        assert_eq!(
            body["status"], "delivered",
            "a self-assigned task dispatches (owner == target_agent): {body}"
        );
        assert_eq!(rows.lock().unwrap().len(), 1, "one sentence, one row");

        // Unknown project: the gap is named, and nothing was created.
        let missing = serde_json::json!({
            "project_id": "p-missing",
            "task_id": "t-2",
            "target_agent": "u-dana",
            "owner": "u-dana",
            "project_owner": "u-dana",
            "message": "do the other thing",
            "assignment_brief": "",
            "message_id": "pm-self-2",
        });
        let resp = crate::http::intent::intent_routes()
            .with_state(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intents/task-dispatch")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer svc-token")
                    .body(Body::from(missing.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["error_code"], "project_group_missing",
            "a project without a group is reported, not papered over: {body}"
        );
        assert_eq!(
            *creates.lock().unwrap(),
            0,
            "dispatch never provisions a project group — PM owns its roster"
        );
    }

    #[tokio::test]
    async fn human_assignee_gets_one_group_row_and_a_delivered_receipt() {
        let (state, rows) = state().await;
        let (status, body) = dispatch(state, "u-dana").await;
        assert_eq!(status, StatusCode::OK, "dispatch: {body}");
        assert_eq!(
            body["status"], "delivered",
            "PM stamps `dispatched_at` on: {body}"
        );

        let rows = rows.lock().unwrap();
        assert_eq!(rows.len(), 1, "one sentence, one row: {rows:?}");
        let msg = &rows[0]["message"];
        assert_eq!(
            msg["from"], "pm-agent",
            "the voice is the task's creator: {msg}"
        );
        assert_eq!(msg["to"], "u-dana", "the assignment names the human: {msg}");
        assert_eq!(msg["kind"], "agent_message", "PM speaks as an agent: {msg}");
        assert_eq!(msg["body"], "## 背景\n把这页做出来");
        assert_eq!(
            msg["meta"]["task_id"], "t-1",
            "the row stays the task's thread origin (markdown rendering keys on it)"
        );
        assert_eq!(msg["meta"]["message_id"], "pm-human-1");
    }

    #[tokio::test]
    async fn agent_assignee_still_needs_an_installed_target() {
        // The install gate is only bypassed for humans: an agent member that is
        // not installed must still fail, so PM's backoff/surfacing is unchanged.
        let (state, rows) = state().await;
        let (status, body) = dispatch(state, "agent-gone").await;
        assert_eq!(status, StatusCode::OK, "dispatch: {body}");
        assert_eq!(body["error_code"], "target_not_installed", "{body}");
        assert!(
            rows.lock().unwrap().is_empty(),
            "a failed dispatch writes no row"
        );
    }

    #[tokio::test]
    async fn unknown_target_is_not_treated_as_a_human() {
        // Neither typed human nor installed: the old refusal, not a silent row.
        let (state, rows) = state().await;
        let (_, body) = dispatch(state, "u-stranger").await;
        assert_eq!(body["error_code"], "target_not_installed", "{body}");
        assert!(rows.lock().unwrap().is_empty());
    }
}

/// ADR-106 revision 2026-11-04: the `@session` reference validation, pinned to
/// the same "no guessing, direct 400" discipline as the address rules it sits
/// beside. Every refusal here is a client bug caught **before the row is
/// written** — a shape that reaches the Runtime would be a durable row claiming
#[cfg(test)]
mod pm_task_initiator_tests {
    use super::*;

    /// ADR-076 §决策 4 (rev.) — problem 2's fix. A PM-agent-created task
    /// (creator = the PM agent instance) dispatches under the project owner,
    /// so the human who runs the project becomes the session's initiator and
    /// can write it. A blank/absent owner falls back to the creator (a
    /// human-filed task, where the two coincide).
    ///
    /// `aware_users_seed` / `chat_grant` unit tests live in
    /// `middleware/domain/intent/policy.rs`.
    #[test]
    fn pm_task_initiator_prefers_the_project_owner() {
        let owner = pm_task_initiator(Some("nicholas"), "pm-agent-instance");
        assert_eq!(owner, "nicholas");
        // Blank owner → creator (no human project owner resolved).
        assert_eq!(pm_task_initiator(Some("   "), "creator"), "creator");
        // Absent owner → creator (pre-fix behavior for human-filed tasks).
        assert_eq!(pm_task_initiator(None, "creator"), "creator");
    }
}

/// PM task review receipt: auth gate + approve-is-silent. Delivery into a
#[cfg(test)]
mod task_review_receipt_tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use axum::http::Request;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    async fn post_review(
        state: AppState,
        body: serde_json::Value,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let app = crate::http::intent::intent_routes().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intents/task-review")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn bare_state() -> AppState {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-task-review-{}",
            uuid::Uuid::new_v4()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.internal_service_token = Some("svc-token".to_string());
        AppState::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(gw)),
            std::sync::Arc::new(HttpAuth::new(false)),
        )
    }

    fn review_body(result: &str) -> serde_json::Value {
        serde_json::json!({
            "project_id": "p-1",
            "task_id": "t-1",
            "result": result,
            "created_by": "agent-pm",
            "source_session_id": "sess-1",
            "assignee": "agent-dev",
            "title": "Do the thing",
            "review_note": "not yet",
        })
    }

    #[tokio::test]
    async fn bad_token_is_refused() {
        let (status, _) = post_review(bare_state(), review_body("rejected"), "wrong").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn approve_is_silent() {
        let (status, body) = post_review(bare_state(), review_body("approved"), "svc-token").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "skipped");
        assert_eq!(body["reason"], "approve_is_silent");
    }

    #[tokio::test]
    async fn reject_without_running_agents_skips_both_legs() {
        let (status, body) = post_review(bare_state(), review_body("rejected"), "svc-token").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");
        // Bare AppState has no runtime HTTP registry — both legs skip the same way.
        assert_eq!(body["creator"], "skipped:runtime_registry_unavailable");
        assert_eq!(body["assignee"], "skipped:runtime_registry_unavailable");
    }
}

/// Plan §7 G5: the doc review receipt route. The three outcomes the doc
/// service can see — refused (no/bad token), skipped (proposer is not an
/// installed agent), and the delivered path (which needs the full MQTT
/// plane) — are pinned here; the delivery itself is `wake_and_deliver`,
#[cfg(test)]
mod doc_review_receipt_tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use axum::http::Request;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    async fn post_receipt(
        state: AppState,
        body: serde_json::Value,
        token: &str,
    ) -> (StatusCode, serde_json::Value) {
        let app = crate::http::intent::intent_routes().with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intents/doc-review")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 4096).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn receipt_body(submitted_by: &str) -> serde_json::Value {
        serde_json::json!({
            "request_id": "r-abc123",
            "doc_id": "doc-1",
            "path": "项目管理/p-1/技术方案/x.md",
            "result": "approved",
            "submitted_by": submitted_by,
            "source_session_id": "sess-exec-1",
            "reviewed_by": "u-dana",
            "review_note": "ok",
        })
    }

    fn bare_state() -> AppState {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-doc-receipt-{}",
            uuid::Uuid::new_v4()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.internal_service_token = Some("svc-token".to_string());
        AppState::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(gw)),
            std::sync::Arc::new(HttpAuth::new(false)),
        )
    }

    #[tokio::test]
    async fn bad_token_is_refused() {
        let (status, _) = post_receipt(bare_state(), receipt_body("agent-1"), "wrong").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn missing_fields_are_refused() {
        // The struct-level contract: request_id and submitted_by are the
        // two fields without defaults — a body missing either is refused
        // before any lookup. (The endpoint's own trim-check for empty
        // values sits behind serde, so the JSON-schema refusal is the
        // observable behavior for a missing key.)
        let body = serde_json::json!({ "result": "approved", "doc_id": "doc-1" });
        let (status, v) = post_receipt(bare_state(), body, "svc-token").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    }

    #[tokio::test]
    async fn non_terminal_result_is_refused() {
        let mut body = receipt_body("agent-1");
        body["result"] = serde_json::json!("pending");
        let (status, _) = post_receipt(bare_state(), body, "svc-token").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// A human proposer (or an uninstalled package) has no Runtime to wake:
    /// the receipt is skipped, the review response must not be an error.
    #[tokio::test]
    async fn proposer_not_installed_is_skipped_not_failed() {
        let (status, body) = post_receipt(bare_state(), receipt_body("u-dana"), "svc-token").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"], "skipped");
        assert_eq!(body["reason"], "proposer_not_installed");
    }

    /// The chat notice is still facts-only (the 2026-12-09 defect was an
    /// orphan *new* execution session). The wake leg reuses the recorded
    /// `source_session_id` and never invents one.
    #[test]
    fn the_receipt_is_an_unthreaded_notice_of_facts_not_a_sentence() {
        let req: DocReviewReceiptRequest =
            serde_json::from_value(receipt_body("agent-1")).expect("receipt body");
        assert_eq!(req.source_session_id.as_deref(), Some("sess-exec-1"));
        let row = review_receipt_row("u-owner", &req, "approved");
        assert_eq!(row.kind, acowork_core::intent::chat_kinds::SYSTEM_NOTICE);
        assert_eq!(row.from, "agent-1", "the writer must be a participant");
        assert_eq!(row.to, "u-owner");
        assert_eq!(row.meta["notice_type"], "doc_review_approved");
        assert!(
            row.meta.get("in_reply_to").is_none(),
            "the proposal was never a chat row — there is nothing to thread to"
        );
        assert_eq!(row.meta["conversation_id"], "docreq:r-abc123");
        for needle in ["项目管理/p-1/技术方案/x.md", "ok"] {
            assert!(row.body.contains(needle), "{needle} missing: {}", row.body);
        }
        assert!(
            !row.body.contains("approved"),
            "the verdict belongs to the notice type, not to the body: {}",
            row.body
        );
        let rejected = review_receipt_row("u-owner", &req, "rejected");
        assert_eq!(rejected.meta["notice_type"], "doc_review_rejected");
    }

    #[test]
    fn wake_content_names_path_request_and_optional_note() {
        let req: DocReviewReceiptRequest =
            serde_json::from_value(receipt_body("agent-1")).expect("receipt body");
        let approved = doc_review_wake_content(&req, "approved");
        assert!(approved.contains("approved"), "{approved}");
        assert!(
            approved.contains("项目管理/p-1/技术方案/x.md"),
            "{approved}"
        );
        assert!(approved.contains("r-abc123"), "{approved}");
        assert!(approved.contains("Reason: ok"), "{approved}");
        let rejected = doc_review_wake_content(&req, "rejected");
        assert!(rejected.contains("rejected"), "{rejected}");
    }

    /// Installed proposer + recorded source session, but no Runtime registry:
    /// wake skips the same way as task-review; chat skips (no owner store);
    /// overall status stays `ok` so fire-and-forget never fails the review.
    #[tokio::test]
    async fn reject_without_runtime_skips_wake_leg() {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-doc-receipt-wake-{}",
            uuid::Uuid::new_v4()
        ));
        let mut gw = GatewayState::new(&dir.to_string_lossy());
        gw.internal_service_token = Some("svc-token".to_string());
        let instance = "11111111-1111-4111-8111-111111111111";
        let toml = "agent_id = \"com.test.doc\"\nversion = \"1.0.0\"\nname = \"Doc\"\ndescription = \"d\"\nauthor = \"t\"\nruntime_version = \"0.1.0\"\n";
        let manifest = acowork_core::AgentManifest::from_toml(toml).expect("manifest");
        gw.installed_agents.insert(
            instance.to_string(),
            crate::startup::state::AgentInfo {
                instance_id: instance.to_string(),
                agent_id: "com.test.doc".to_string(),
                version: "1.0.0".to_string(),
                name: "Doc".to_string(),
                install_path: "/tmp/pkg/com.test.doc".to_string(),
                manifest,
                node_id: "local".to_string(),
            },
        );
        let state = AppState::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(gw)),
            std::sync::Arc::new(HttpAuth::new(false)),
        );
        let mut body = receipt_body(instance);
        body["result"] = serde_json::json!("rejected");
        let (status, v) = post_receipt(state, body, "svc-token").await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["status"], "ok", "{v}");
        assert_eq!(
            v["source_delivery"], "skipped:runtime_registry_unavailable",
            "{v}"
        );
        assert_eq!(v["chat_status"], "skipped:no_owner_chat", "{v}");
    }
}
