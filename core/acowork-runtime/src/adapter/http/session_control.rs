//! Session control plane over HTTP (ADR-076 §决策 4).
//!
//! Session **writes** used to be MQTT-only (`acowork/agents/{id}/sessions/
//! control/{cmd}`). They moved here so the Gateway's auth middleware can
//! authenticate the caller — an MQTT control message carries no identity
//! (the broker has no way to stamp one; see ADR-076 §决策 4 implementation
//! notes), so `create` could not record an owner and `close`/`delete`
//! could not check one.
//!
//! **The Gateway is the only trusted source of identity.** Every request
//! arrives through the reverse proxy with `x-user-id` already stripped of
//! any client-supplied value and re-derived from the caller's access token
//! (`acowork-gateway`'s `auth_middleware`). ADR-114: the account system is
//! always present, so an absent header means an internal/trusted caller
//! with no scope to enforce, not a deployment mode.
//!
//! Writes are *not* the same as reads: a public session is visible to
//! every account but owned by one. See [`SessionMeta::is_writable_by`].

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};

use std::sync::Arc;

use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::conversation::{
    SessionMeta, SessionScope, SessionVisibility, read_session_meta,
};
use crate::adapter::http::server::HttpState;
use crate::service::SessionControlService;
use acowork_core::session_meta::SessionToolPolicy;

/// The header the Gateway uses to hand the Runtime the caller's scope.
///
/// Kept in sync with `acowork-gateway`'s `auth_middleware::USER_SCOPE_HEADER`.
pub(crate) const USER_SCOPE_HEADER: &str = "x-user-id";
/// The administrator's own uid, injected beside [`USER_SCOPE_HEADER`] when
/// `x-user-id` is the `*` sentinel (ADR-076 §决策 4). Kept in sync with the
/// Gateway's `auth_middleware::ADMIN_SCOPE_HEADER`.
pub(crate) const ADMIN_SCOPE_HEADER: &str = "x-acowork-scope-admin";
/// Comma-separated Chat session ids the caller participates in
/// (design 27 §8.2). Kept in sync with the Gateway's injection.
pub(crate) const CHAT_SCOPE_HEADER: &str = "x-acowork-chat-scope";

/// Body of `POST /sessions` — all fields optional.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct CreateSessionBody {
    #[serde(default)]
    pub(crate) workspace_id: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) provider: Option<String>,
    /// ADR-076 §决策 4: omit (or `null`) for the public default.
    #[serde(default)]
    pub(crate) visibility: Option<SessionVisibility>,
    /// ADR-099: bind the new session to this Chat session — the same
    /// `chat_session_id` + `Members` pair the router's `dispatch(new)`
    /// stamps (design 27 §8.2). The Chat surface's `+` button uses it: the
    /// session the user just opened is then a router candidate, so a later
    /// chat message can be handed to it instead of starting a third line.
    /// Silently ignored when the caller's injected Chat membership does not
    /// name the id — creation must not fail over a binding, and an unbound
    /// session is merely not a chat candidate.
    #[serde(default)]
    pub(crate) chat_session_id: Option<String>,
}

/// Body of `PUT /sessions/{sid}/visibility`.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct SetVisibilityBody {
    /// `null` clears the field, restoring the public default.
    pub(crate) visibility: Option<SessionVisibility>,
}

type ApiError = (StatusCode, Json<serde_json::Value>);

fn err(status: StatusCode, message: impl Into<String>) -> ApiError {
    (status, Json(serde_json::json!({ "error": message.into() })))
}

/// Derive the caller's scope from the Gateway-injected headers.
pub(crate) fn scope_from_headers(headers: &HeaderMap) -> SessionScope {
    SessionScope::from_headers(
        headers.get(USER_SCOPE_HEADER).and_then(|v| v.to_str().ok()),
        headers.get(ADMIN_SCOPE_HEADER).and_then(|v| v.to_str().ok()),
        headers.get(CHAT_SCOPE_HEADER).and_then(|v| v.to_str().ok()),
    )
}

/// Read a session's meta off disk, mapping "not found" to 404.
///
/// Looks in the primary `conversations/` store and ADR-135 child host
/// workspaces (`subagents/*/workspace/conversations/`) so chat-host UUIDs
/// authorize the same way execute sessions do.
pub(crate) fn load_meta(state: &HttpState, sid: &str) -> Result<SessionMeta, ApiError> {
    crate::middleware::domain::conversation::read_session_meta_in_agent_tree(&state.work_dir, sid)
        .map_err(|_| not_found(sid))
}

/// 404 for both "no such session" and "not yours".
///
/// Distinguishing them would turn this endpoint into an existence oracle
/// for sessions the caller cannot read — the same information the
/// listing filter is there to withhold.
fn not_found(sid: &str) -> ApiError {
    err(
        StatusCode::NOT_FOUND,
        format!("session not found: {sid}"),
    )
}

/// Shared node-token gate for `/intent-context/*` (close + message).
fn authorize_intent_context(state: &HttpState, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = state
        .agent_core
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|c| c.config.mqtt_password.clone()))
        .filter(|t| !t.is_empty());
    if let Some(expected) = expected {
        let provided = headers
            .get(acowork_core::auth::NODE_TOKEN_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
            return Err(err(
                StatusCode::UNAUTHORIZED,
                "intent context requires the node token",
            ));
        }
    }
    Ok(())
}

/// `POST /intent-context/close` — design 27 §4.1 T2-a: a PM task reached a
/// terminal state, so its logical execution context ends. The Gateway
/// (acting for the PM service) resolves the target instance and calls this
/// with the registry key (`conv:task:{project}:{task}`); the Runtime closes
/// the mapped execution session and drops the mapping. Idempotent.
///
/// Authorization: Gateway-proxied calls carry the hosting node's
/// `X-ACowork-Node-Token` (stamped by the reverse proxy, the same machine
/// credential the node HTTP surface checks). When the Runtime has a node
/// token configured, a mismatch is rejected; in local mode (no token) the
/// loopback bind is the boundary — the same tiering every other Runtime
/// surface applies.
pub(crate) async fn post_close_intent_context(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize_intent_context(&state, &headers)?;
    let key = req
        .get("key")
        .and_then(|v| v.as_str())
        .filter(|k| !k.is_empty())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "key is required"))?;
    let sm = session_manager(&state).await?;
    sm.lock()
        .await
        .close_intent_context(key)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(serde_json::json!({ "status": "closed", "key": key })))
}

/// `POST /intent-context/message` — deliver a notice into the execution
/// session mapped to an intent key (PM task review receipt → assignee).
/// Skips when no mapping exists (task never dispatched) so a creation-gate
/// reject cannot open an orphan session.
pub(crate) async fn post_intent_context_message(
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorize_intent_context(&state, &headers)?;
    let key = req
        .get("key")
        .and_then(|v| v.as_str())
        .filter(|k| !k.is_empty())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "key is required"))?;
    let content = req
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if content.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "content is required"));
    }
    let message_id = req
        .get("message_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("pm-review-{}", uuid::Uuid::new_v4()));

    let sm = session_manager(&state).await?;
    let sid = sm
        .lock()
        .await
        .lookup_intent_session(key)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let Some(sid) = sid else {
        return Ok(Json(serde_json::json!({
            "status": "skipped",
            "reason": "no_mapping",
            "key": key,
        })));
    };

    open_for_action(&state, &sid, "send").await?;
    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "chat_message",
        &sid,
        InboundMessage::ChatMessage {
            content,
            message_id: message_id.clone(),
            chat_trigger_row_id: String::new(),
            command: String::new(),
            params_json: String::new(),
            answerable_by: String::new(),
            speaker: None,
            interrupt: None,
        },
    )
    .await;
    if !queued {
        return Ok(Json(serde_json::json!({
            "status": "failed",
            "reason": "session_not_queued",
            "key": key,
            "session_id": sid,
        })));
    }
    Ok(Json(serde_json::json!({
        "status": "delivered",
        "key": key,
        "session_id": sid,
        "message_id": message_id,
    })))
}

/// Timing-unsafe comparison would leak token bytes over loopback only in
/// theory; keep the node-proxy pattern anyway (same shape as
/// `acowork-node`'s `constant_time_eq`).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Authorize a **read** of `sid`. Returns the meta on success.
pub(crate) fn authorize_read(
    state: &HttpState,
    sid: &str,
    scope: &SessionScope,
) -> Result<SessionMeta, ApiError> {
    let meta = load_meta(state, sid)?;
    if meta.is_readable_by(scope) {
        Ok(meta)
    } else {
        Err(not_found(sid))
    }
}

/// ADR-076 §决策 4: may this caller change who can read `meta`?
///
/// Sharing is the owner's decision, and an unclaimed session has no owner
/// to make it. [`authorize_write`] only asks whether the caller may
/// *modify* the session — deliberately permissive for ownerless data, so
/// nobody is locked out of their pre-account history — but who may
/// *re-share* it is a narrower question:
///
/// * owned session → the owner (already checked by `authorize_write`)
/// * unclaimed session → an administrator only. Otherwise any account
///   could flip a shared ownerless session to private and hide it from
///   everyone, or flip an unclaimed-but-private one back and re-share it.
fn may_change_visibility(meta: &SessionMeta, scope: &SessionScope) -> bool {
    meta.initiator.is_some()
        || matches!(
            scope,
            SessionScope::Unfiltered | SessionScope::Admin { .. }
        )
}

/// Plan D1: refuse `field` unless the caller's tier allows it.
///
/// [`authorize_write`] answers "may this caller write the session at all"; this
/// answers "may it write *this*". The two are different questions now that the
/// intervention tier exists: an intervener may re-point a run at a usable model
/// and must not re-premise it (workspace, tool set, who can read it, whether it
/// exists). The table it consults lives in `acowork_core::session_meta` so the
/// HTTP answer and the `SessionInfo.capabilities` advertisement cannot drift.
pub(crate) fn require_field(
    meta: &SessionMeta,
    scope: &SessionScope,
    field: crate::middleware::domain::conversation::ConfigField,
) -> Result<(), ApiError> {
    let authority = meta.authority_for(scope);
    if authority.may(field) {
        return Ok(());
    }
    Err(err(
        StatusCode::FORBIDDEN,
        format!(
            "{} may not change `{}` on this session",
            authority.as_str(),
            field.as_str()
        ),
    ))
}

/// Authorize a **write** to `sid`. Returns the meta on success.
pub(crate) fn authorize_write(
    state: &HttpState,
    sid: &str,
    scope: &SessionScope,
) -> Result<SessionMeta, ApiError> {
    let meta = load_meta(state, sid)?;
    if meta.is_writable_by(scope) {
        Ok(meta)
    } else {
        Err(not_found(sid))
    }
}

/// Authorize context compression on `sid` — the one write the Chat surfaces
/// aim at the Chat host session.
///
/// The Chat host is created by the agent, so its `initiator` is the parent
/// *instance* id: no account can ever match it, and [`authorize_write`]
/// refuses every caller (the trim button 404'd silently into a console warn).
/// Its authority is the account's Chat membership — the same
/// [`may_bind_chat`] set every other chat-scoped check reads. Every other
/// session keeps the initiator rule untouched.
pub(crate) fn authorize_compress(
    state: &HttpState,
    sid: &str,
    scope: &SessionScope,
) -> Result<(), ApiError> {
    let meta = load_meta(state, sid)?;
    if may_compress(&meta, scope, is_chat_host(state, sid)) {
        return Ok(());
    }
    Err(not_found(sid))
}

/// The compress gate. The initiator rule first; then the Chat-host carve-out —
/// that session's `initiator` matches no account, so its authority is the
/// caller's membership in the bound Chat (the same set [`may_bind_chat`]
/// reads). `is_chat_host = false` for every execution session, so the
/// carve-out can never become a write grant on someone else's run.
fn may_compress(meta: &SessionMeta, scope: &SessionScope, is_chat_host: bool) -> bool {
    meta.is_writable_by(scope)
        || (is_chat_host
            && meta
                .chat_session_id
                .as_deref()
                .is_some_and(|chat| may_bind_chat(scope, chat)))
}

/// `true` when `sid`'s meta row lives in the Chat child workspace — the
/// ADR-135 Chat host, never an execution session. The `is_dir` guard keeps
/// the store from being created for an agent that has no Chat child.
fn is_chat_host(state: &HttpState, sid: &str) -> bool {
    let conv = state
        .work_dir
        .join("subagents")
        .join(crate::middleware::domain::package::subagents::CHAT_SUBAGENT_NAME)
        .join("workspace")
        .join("conversations");
    conv.is_dir() && read_session_meta(&conv, sid).is_ok()
}

/// The live `SessionManager`, or 503 while the Runtime is still booting.
///
/// Returns the shared handle rather than a guard: `SessionManager`'s
/// mutating methods need `&mut` across an `.await`, so the caller locks.
pub(crate) async fn session_manager(
    state: &HttpState,
) -> Result<Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>, ApiError> {
    state
        .session_manager_slot
        .read()
        .await
        .clone()
        .ok_or_else(|| err(StatusCode::SERVICE_UNAVAILABLE, "session manager not ready"))
}

/// Late-bound [`SessionControlService`], or 503 while Phase B is still
/// wiring `SessionManager` (debt D-011).
pub(crate) async fn session_control(
    state: &HttpState,
) -> Result<Arc<dyn SessionControlService>, ApiError> {
    state
        .session_control
        .lock()
        .await
        .clone()
        .ok_or_else(|| err(StatusCode::SERVICE_UNAVAILABLE, "session control service not ready"))
}

/// Build a lifecycle publisher from the Runtime's MQTT client.
///
/// Session lifecycle events (`created` / `deleted` / `opened`) are still
/// published over MQTT even though the *command* now arrives over HTTP:
/// the Desktop subscribes to them, and they are the only signal other
/// observers get. A missing client (broker not connected) degrades to
/// "no event", never to a failed write.
async fn lifecycle_publisher(
    state: &HttpState,
) -> Option<crate::adapter::mqtt::MqttChunkPublisher> {
    // Clone the `Arc` out of the slot before awaiting the inner lock, so
    // the slot guard is never held across an await.
    let shared = state.mqtt_client.lock().await.clone()?;
    let client = shared.lock().await;
    Some(crate::adapter::mqtt::MqttChunkPublisher::from_runtime_client(&client))
}

async fn publish_lifecycle(
    state: &HttpState,
    event_type: &str,
    payload: acowork_core::mqtt_proto::data_envelope::Payload,
) {
    let Some(publisher) = lifecycle_publisher(state).await else {
        tracing::debug!(event_type, "no MQTT client; skipping lifecycle event");
        return;
    };
    let envelope = acowork_core::mqtt_proto::DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(payload),
    };
    if let Err(e) = publisher.publish_lifecycle(event_type, &envelope).await {
        tracing::warn!(event_type, error = %e, "failed to publish session lifecycle event");
    }
}

/// ADR-099: may this caller bind a freshly created session to `chat_id`?
///
/// Membership comes from the Gateway-injected `x-acowork-chat-scope` — the
/// same set the `Members` read check uses, and the same trust rule (the
/// middleware strips any client-supplied copy). `Unfiltered` (an internal
/// caller with no scope header, or the wildcard admin scope) has nothing to
/// check against and binds directly; a scoped administrator binds through
/// its own membership, exactly like any other account.
///
/// A `false` answer skips the binding; it never rejects the creation. The
/// header is best-effort injection, and an unbound session is merely not a
/// chat candidate — a valid request must not fail over it.
fn may_bind_chat(scope: &SessionScope, chat_id: &str) -> bool {
    match scope {
        SessionScope::Unfiltered => true,
        SessionScope::Admin { chats, .. } | SessionScope::User { chats, .. } => {
            chats.iter().any(|c| c == chat_id)
        }
    }
}

/// What a create request's `visibility` resolves to once the chat binding is
/// taken into account (ADR-099).
#[derive(Debug, PartialEq, Eq)]
struct VisibilityDecision {
    /// Visibility to write now. `None` = nothing to write: the binding already
    /// stamped the value, or the caller expressed no preference.
    apply: Option<SessionVisibility>,
    /// Visibility to report back — what is actually on disk, not what was ask
    /// for. A binding skipped by the scope check is echoed as `None` too, so
    /// the surface never renders a state that did not happen.
    effective: Option<SessionVisibility>,
    /// Requested value that was dropped because the binding owns it.
    ignored: Option<SessionVisibility>,
}

/// The (`chat_session_id`, `Members`) pair is what the group read check depends
/// on (design 27 §8.2) and `stamp_chat_binding` writes both together, so a body
/// field must not be able to turn a group-bound session back to `public` (leaks
/// it to other chats' readers) or `private` (the group stops seeing its own
/// task). Without a binding, the request is the creation-time override of
/// ADR-076 §决策 4 and applies as given.
///
/// Binding itself stays fail-soft: a non-member gets no binding and keeps its
/// own visibility choice.
fn visibility_with_binding(
    bound_chat: Option<&str>,
    requested: Option<SessionVisibility>,
) -> VisibilityDecision {
    if bound_chat.is_none() {
        return VisibilityDecision {
            apply: requested,
            effective: requested,
            ignored: None,
        };
    }
    VisibilityDecision {
        apply: None,
        effective: Some(SessionVisibility::Members),
        ignored: requested.filter(|v| *v != SessionVisibility::Members),
    }
}

/// `POST /sessions` — create a session owned by the caller.
pub(crate) async fn post_create_session(
    State(state): State<HttpState>,
    headers: HeaderMap,
    body: Option<Json<CreateSessionBody>>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let scope = scope_from_headers(&headers);
    let body = body.map(|Json(b)| b).unwrap_or_default();

    let control = session_control(&state).await?;
    let owner = scope.caller_uid().map(str::to_string);
    let sid = control
        .create_frontend_session(
            body.workspace_id.as_deref(),
            body.model.as_deref(),
            body.provider.as_deref(),
            owner.as_deref(),
        )
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    // ADR-099: a Chat-surface creation carries its chat id. Membership is
    // checked against the Gateway-injected `x-acowork-chat-scope` (the same
    // set the `Members` read check uses); `Unfiltered` — administrator or
    // local mode, where no account system exists to check against — binds
    // directly. A non-member gets no binding and no error: the header is
    // best-effort injection, and refusing here would break session creation
    // for a request that is otherwise valid.
    let chat_id = body
        .chat_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut bound_chat: Option<String> = None;
    if let Some(chat_id) = chat_id {
        if may_bind_chat(&scope, chat_id) {
            control.stamp_chat_binding(Some(chat_id), &sid).await;
            bound_chat = Some(chat_id.to_string());
        } else {
            tracing::warn!(
                session_id = %sid,
                chat_session_id = %chat_id,
                "chat binding skipped: caller is not a member of that chat session"
            );
        }
    }

    // ADR-076 §决策 4: a session created by an identified account is
    // private from birth (stamped in `create_frontend_session`); an
    // ownerless one (local mode) stays public. An explicit `visibility` in
    // the body wins — this is the creation-time override — **except** over a
    // chat binding; see [`visibility_with_binding`].
    let decision = visibility_with_binding(bound_chat.as_deref(), body.visibility);
    if let Some(visibility) = decision.apply {
        control
            .set_session_visibility(&sid, Some(visibility))
            .await;
    }
    if let Some(ignored) = decision.ignored {
        tracing::warn!(
            session_id = %sid,
            chat_session_id = ?bound_chat,
            requested_visibility = ?ignored,
            "explicit visibility ignored on a chat-bound session — the binding owns it"
        );
    }

    // The `sessions/created` announce is NOT published here: it lives inside
    // `SessionManager::create_frontend_session`, the funnel every creation
    // path shares, so an out-of-band session (PM task dispatch, cron turn,
    // chat router dispatch) announces itself too (regression t-b2167242).
    let created_at = chrono::Utc::now().to_rfc3339();

    tracing::info!(session_id = %sid, initiator = ?scope.caller_uid(), "HTTP: session created");
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "session_id": sid,
            "created_at": created_at,
            "initiator": scope.caller_uid(),
            "visibility": decision.effective,
            "chat_session_id": bound_chat,
        })),
    ))
}

/// Announce that `sid` is Active, and return the metadata a caller may want to
/// echo back: `(status, model, provider, last_active_at)`.
///
/// ADR-038: activation is **broadcast, never polled** — another Desktop tab or
/// the mobile client only learns that a session left disk from this event.
/// Every path that can activate therefore announces, which is why the implicit
/// reopen on the write path (`post_send_message`) goes through here too: that
/// reopen is caused by a message, not by a client asking, so no client would
/// otherwise hear about it.
///
/// Best-effort by contract: a failed publish is logged and never becomes a
/// request error — the session really is Active either way.
async fn announce_session_opened(
    state: &HttpState,
    sm: &Arc<tokio::sync::Mutex<crate::middleware::domain::agent::session::SessionManager>>,
    sid: &str,
    outcome: crate::middleware::domain::agent::session::SessionOpenOutcome,
) -> (&'static str, Option<String>, Option<String>, Option<String>) {
    let status = match outcome {
        crate::middleware::domain::agent::session::SessionOpenOutcome::AlreadyActive => "already_active",
        crate::middleware::domain::agent::session::SessionOpenOutcome::ResumedFromDisk => "resumed_from_disk",
    };
    let (model, provider, last_active_at) = sm
        .lock()
        .await
        .session_metadata_summary(sid, &state.work_dir.join("conversations"));
    if let Some(publisher) = lifecycle_publisher(state).await
        && let Err(e) = publisher
            .publish_session_opened(
                sid,
                status,
                model.clone(),
                provider.clone(),
                last_active_at.clone(),
            )
            .await
    {
        tracing::warn!(session_id = %sid, error = %e, "failed to publish SessionOpened");
    }
    (status, model, provider, last_active_at)
}

/// `POST /sessions/{sid}/open` — activate a Closed session (ADR-038).
///
/// ADR-076 §决策 4: **write**-gated, and only ever called by the session's
/// owner (or an admin). A viewer of a public session must NOT activate it:
/// `Active` / `Closed` is per-session **global** state, not per-connection,
/// so a viewer-triggered activation is a lifecycle change nobody can undo —
/// the viewer cannot close it (closing is write-gated, deliberately: a
/// bystander must not tear down the owner's session) and the owner has no
/// idea they are holding it. That would leave a session resident in the
/// Runtime with no one responsible for releasing it.
///
/// Read-only viewing therefore does not need this endpoint at all: history
/// is fetched over HTTP (`GET /messages`, read-gated) and the event stream
/// arrives on the Desktop's wildcard MQTT subscription whenever the session
/// genuinely is Active. See `apps/acowork-desktop/src/stores/chatStore.ts`
/// (`openSession`), which skips this call entirely when `can_write` is
/// false.
pub(crate) async fn post_open_session(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    let outcome = session_control(&state)
        .await?
        .open_session(&sid)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        // The session exists on disk (we read its meta above) but has no
        // meta the manager recognizes — a real inconsistency, not a 404.
        .ok_or_else(|| err(StatusCode::NOT_FOUND, format!("session not found: {sid}")))?;

    // NOTE: `resume_session` already refreshed this session's retained
    // `SessionConfig` snapshot (so a stale `llm_availability` from the
    // startup race cannot keep the Desktop's "syncing LLM config" banner
    // up) — the invariant lives in the open state machine, not here.
    // MQTT announce stays in the adapter (debt D-011).

    let sm = session_manager(&state).await?;
    let (status, model, provider, last_active_at) =
        announce_session_opened(&state, &sm, &sid, outcome).await;

    Ok(Json(serde_json::json!({
        "session_id": sid,
        "status": status,
        "model": model,
        "provider": provider,
        "last_active_at": last_active_at,
    })))
}

/// `POST /sessions/{sid}/close` — graceful close (keeps JSONL, distils).
pub(crate) async fn post_close_session(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    // Idempotent by design: re-closing an already-closed session is a
    // no-op, not an error (matching the MQTT handler it replaces).
    if let Err(e) = session_control(&state).await?.close_session(&sid).await {
        tracing::debug!(session_id = %sid, error = %e, "close reported error (idempotent)");
    }

    publish_lifecycle(
        &state,
        "deleted",
        acowork_core::mqtt_proto::data_envelope::Payload::SessionDeleted(
            acowork_core::mqtt_proto::SessionDeleted {
                agent_id: state.agent_id.clone(),
                session_id: sid.clone(),
                deleted_at: chrono::Utc::now().to_rfc3339(),
            },
        ),
    )
    .await;

    Ok(Json(serde_json::json!({ "session_id": sid, "closed": true })))
}

/// `DELETE /sessions/{sid}` — remove the session and its files.
pub(crate) async fn delete_session(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    let meta = authorize_write(&state, &sid, &scope)?;
    // Plan D1: deleting is an owner action even though it is spelled as a
    // write — an intervener rescues a run, it does not erase the record of it.
    require_field(&meta, &scope, crate::middleware::domain::conversation::ConfigField::Delete)?;

    // ADR-133: thin SessionControlService façade (same SessionManager call).
    session_control(&state)
        .await?
        .delete_session(&sid)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;

    publish_lifecycle(
        &state,
        "deleted",
        acowork_core::mqtt_proto::data_envelope::Payload::SessionDeleted(
            acowork_core::mqtt_proto::SessionDeleted {
                agent_id: state.agent_id.clone(),
                session_id: sid.clone(),
                deleted_at: chrono::Utc::now().to_rfc3339(),
            },
        ),
    )
    .await;

    Ok(Json(serde_json::json!({ "session_id": sid, "deleted": true })))
}

/// Which session ids a `DELETE /sessions` may remove for `scope`.
///
/// Split out of [`clear_sessions`] so the ownership filter is testable
/// without a live `SessionManager`.
fn clearable_session_ids(rows: &[(String, SessionMeta)], scope: &SessionScope) -> Vec<String> {
    rows.iter()
        .filter(|(_, meta)| meta.is_writable_by(scope))
        .map(|(sid, _)| sid.clone())
        .collect()
}

/// `DELETE /sessions` — remove every session the caller may write to.
///
/// Bulk form of [`delete_session`]: each session goes through the same
/// `SessionManager::delete_session` path (task close, session-meta row in
/// SQLite, the `{sid}.jsonl` conversation file and its ADR-106 round side
/// table, latest-session recompute),
/// so a cleared agent leaves no orphaned rows or files behind. The
/// conversation full-text index is purged lazily by its own sweep once the
/// JSONL files are gone — the same contract single-session delete relies on.
pub(crate) async fn clear_sessions(
    State(state): State<HttpState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    let conversations_dir = state.work_dir.join("conversations");

    // Enumerate from the session-meta store (SQLite), not memory: most
    // sessions are idle-evicted. `is_writable_by` is the same authorization
    // predicate `authorize_write` applies to a single-session DELETE.
    let ids = clearable_session_ids(
        &crate::middleware::domain::conversation::scan_sessions_from_meta(&conversations_dir),
        &scope,
    );

    let control = session_control(&state).await?;
    for sid in &ids {
        control
            .delete_session(sid)
            .await
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    }

    // One lifecycle event per deleted session, mirroring `delete_session`.
    for sid in &ids {
        publish_lifecycle(
            &state,
            "deleted",
            acowork_core::mqtt_proto::data_envelope::Payload::SessionDeleted(
                acowork_core::mqtt_proto::SessionDeleted {
                    agent_id: state.agent_id.clone(),
                    session_id: sid.clone(),
                    deleted_at: chrono::Utc::now().to_rfc3339(),
                },
            ),
        )
        .await;
    }

    tracing::info!(count = ids.len(), "HTTP: cleared all sessions");
    Ok(Json(serde_json::json!({ "deleted": ids.len() })))
}

/// `PUT /sessions/{sid}/visibility` — share or unshare a session.
///
/// Owner-only (`is_writable_by`): handing out read access is a write.
pub(crate) async fn put_session_visibility(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SetVisibilityBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    let meta = authorize_write(&state, &sid, &scope)?;
    // Plan D1: re-sharing is the owner's call. This is load-bearing for the
    // intervention tier: every agent-to-agent session *has* an initiator (the
    // dispatching agent), so `may_change_visibility` alone says yes — and an
    // intervener could then hide from its own rescuers the run it was added to
    // rescue.
    require_field(&meta, &scope, crate::middleware::domain::conversation::ConfigField::Visibility)?;

    if !may_change_visibility(&meta, &scope) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "only an administrator may change the visibility of an unowned session",
        ));
    }

    let ok = session_control(&state)
        .await?
        .set_session_visibility(&sid, body.visibility)
        .await;

    if !ok {
        return Err(not_found(&sid));
    }

    Ok(Json(serde_json::json!({
        "session_id": sid,
        "visibility": body.visibility,
    })))
}

/// Body of `PUT /sessions/{sid}/tool-policy`.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct PutToolPolicyBody {
    /// `null` (or an omitted field) means "inherit the agent layer" and
    /// clears the column. Wrapped in an object rather than sent bare so a
    /// reset is expressible and distinguishable from a malformed body.
    #[serde(default)]
    pub(crate) tool_policy: Option<SessionToolPolicy>,
}

/// `GET /sessions/{sid}/tool-policy` — the session's own tool narrowing.
///
/// `tool_policy: null` means the session inherits the agent layer
/// (`agent-tools.json` / `agent-mcp.json`) unchanged — the state every new
/// session starts in. A non-null policy is a *narrowing* only: the layer can
/// remove what the agent exposes, never add to it
/// (`agent/session/session_tool_layer.rs`).
///
/// `authorize_read`: seeing which tools a session runs with is reading its
/// configuration, not changing it.
pub(crate) async fn get_session_tool_policy(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;

    let policy = session_manager(&state)
        .await?
        .lock()
        .await
        .session_tool_policy(&sid);

    Ok(Json(serde_json::json!({
        "session_id": sid,
        "tool_policy": policy,
    })))
}

/// `PUT /sessions/{sid}/tool-policy` — replace the session's tool narrowing.
///
/// Replace semantics, not a per-item toggle: the caller sends the complete
/// policy it wants the session to run with (`{"tool_policy": null}` =
/// inherit). Keeping the endpoint idempotent is what lets the desktop
/// optimistic toggle survive a retry, and it leaves exactly one writer —
/// the UI — so there is no read-modify-write race to lose.
///
/// Names are stored as given. An entry naming a tool the agent no longer
/// exposes is inert (the layer only filters), so it needs no validation —
/// and validating here would make a concurrent agent-side tool change turn
/// an unrelated toggle into a 400.
pub(crate) async fn put_session_tool_policy(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PutToolPolicyBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    let policy = body.tool_policy.filter(|p| !p.is_empty());
    let ok = session_manager(&state)
        .await?
        .lock()
        .await
        .set_session_tool_policy(&sid, policy.clone());

    if !ok {
        return Err(not_found(&sid));
    }

    tracing::info!(
        session_id = %sid,
        inherits_agent = policy.is_none(),
        "HTTP: session tool policy updated"
    );

    Ok(Json(serde_json::json!({
        "session_id": sid,
        "tool_policy": policy,
    })))
}

/// Body of `PUT /sessions/{sid}/workspace`.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct SetWorkspaceBody {
    pub(crate) workspace_id: String,
}

/// `PUT /sessions/{sid}/workspace` — switch the session's workspace.
///
/// ADR-076 §决策 4: this cannot reuse `PUT /sessions/{sid}/config`. That
/// endpoint funnels into `ConversationSession::apply_config`, which for
/// `workspace_id` only assigns the field and rewrites meta — it does *not*
/// update `current_work_dir` or push the per-session workspace context /
/// prompt file. Doing that is
/// [`SessionManager::route_workspace_switch`]'s job, and it is the
/// documented single entry point for every workspace switch. A config-based
/// "equivalent" would leave tools writing in the old workspace while meta
/// claimed the new one.
pub(crate) async fn put_session_workspace(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    Json(body): Json<SetWorkspaceBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    // `route_workspace_switch` validates `workspace_id` against the
    // resolver and falls back to `__agent_home__` for unknown ids, so an
    // invalid id is not an error here — same as the MQTT path it replaces.
    session_control(&state)
        .await?
        .workspace_switch(&sid, &body.workspace_id)
        .await;

    Ok(Json(serde_json::json!({
        "session_id": sid,
        "workspace_id": body.workspace_id,
    })))
}

// ─────────────────────────────────────────────────────────────────────
// Session *actions* (ADR-076 §决策 4, second wave)
//
// The seven user-triggered actions below (chat, stop, continue, tool
// approval, question answer, single-tool cancel, compression) used to be
// published on the MQTT control topic. They are not ownership decisions,
// but they *are* user actions — and an MQTT control message carries no
// identity, so the Runtime could neither authorize nor audit them.
//
// They now arrive over the Gateway's authenticated HTTP API and are
// pushed into the very same dispatch channel the MQTT path fed
// (`http_dispatch_rx` → `mqtt_dispatch_tx` → `dispatch_inbound`), so the
// business logic is untouched: this module only does the authorization
// and the envelope.
//
// **The HTTP response acknowledges routing, not execution.** 202 means
// "authorized and queued"; the outcome is reported on the MQTT event
// plane the Desktop already subscribes to (`session_not_opened`, error
// chunk events, …). A 404/403 here is the only new failure the frontend
// has to handle, and it means "not your session".
// ─────────────────────────────────────────────────────────────────────

/// 202 when the action reached the dispatch channel, 503 when the Runtime
/// is not ready to accept it yet (Phase A → D startup race).
fn accepted(session_id: &str, label: &str, queued: bool) -> Result<StatusCode, ApiError> {
    if queued {
        tracing::debug!(session_id, label, "HTTP: session action queued");
        Ok(StatusCode::ACCEPTED)
    } else {
        Err(err(
            StatusCode::SERVICE_UNAVAILABLE,
            "runtime dispatch channel not ready",
        ))
    }
}

/// Body of `POST /sessions/{sid}/messages` — mirrors the MQTT
/// `ChatMessage` payload one-for-one.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct SendMessageBody {
    #[serde(default)]
    pub(crate) content: String,
    #[serde(default)]
    pub(crate) message_id: String,
    /// ADR-106 revision (2026-11-16): the id of the `user_message` row the
    /// execution surface just appended to this session's bound Chat with the
    /// same words. Optional: absent (or empty) is every pre-existing client,
    /// and the round then runs unthreaded as before. The Runtime honors it
    /// only for the first round of a chat-bound session — a claim it cannot
    /// honor is dropped, never corrected, so a lying client degrades to the
    /// old shape rather than to a phantom thread. (The two checkable gates
    /// run here; the row's existence is verified by the store when the
    /// reference lands, and a refusal there retries the write unthreaded —
    /// `TurnReference::degraded_mirror_claim`.)
    #[serde(default)]
    pub(crate) chat_trigger_row_id: String,
    /// Slash-command *name* only; the Runtime resolves it against the
    /// agent's SkillRegistry (client-supplied instructions are ignored).
    #[serde(default)]
    pub(crate) command: String,
    /// Opaque JSON **string** (not an object), stored verbatim as
    /// `params_json` — the Runtime parses `attached_items` /
    /// `content_parts` out of it itself.
    #[serde(default)]
    pub(crate) params_json: String,
    /// "I was looking at a running turn and I want this message to take effect
    /// now." Tri-state, matching `IntentEnvelope::interrupt`: absent (`None`)
    /// expresses no choice and the Runtime resolves it from the turn's origin
    /// — a human Chat turn takes effect now. `Some(false)` is an explicit "let
    /// it finish, queue this"; `Some(true)` asks for the abort outright.
    ///
    /// The desktop composer used to synthesize this from two user actions —
    /// type into the local queue, then press the stop button a second time —
    /// which is exactly one user intent spread over two round trips, in an
    /// order the client could not guarantee. Here it is one request; the
    /// ceiling is `TurnOrigin::Chat.policy()` and the ordering (hand the
    /// message off **before** aborting the running turn, and only abort the
    /// generation that was running when the message arrived) is owned by
    /// `SessionManager::send_to_session_superseding`.
    #[serde(default)]
    pub(crate) interrupt: Option<bool>,
}

/// Make sure `sid` has a live session task before an action is dispatched to it.
///
/// `dispatch_inbound` hands the message to the in-memory session task; a
/// session that is only on disk (`Closed`) has no task, so the action would be
/// dropped after a 202 — silently. `Closed` is not an edge case: **every**
/// session is `Closed` right after a Runtime restart and after an idle
/// eviction, which is exactly when a human comes back to a stuck session and
/// presses Stop / Retry / Continue.
///
/// `NotFound` is refused (there is nothing to act on), `Closed` is resumed from
/// disk (and the activation is broadcast, because nobody asked for it), and
/// `Active` is a no-op (an event per action would be pure noise).
async fn open_for_action(
    state: &HttpState,
    sid: &str,
    label: &str,
) -> Result<(), ApiError> {
    // `ensure_session_active` is `resume_session` — same open state machine
    // `SessionControlService::open_session` wraps.
    let opened = session_control(state).await?.open_session(sid).await;
    match opened {
        Ok(Some(crate::middleware::domain::agent::session::SessionOpenOutcome::ResumedFromDisk)) => {
            let sm = session_manager(state).await?;
            let _ = announce_session_opened(
                state,
                &sm,
                sid,
                crate::middleware::domain::agent::session::SessionOpenOutcome::ResumedFromDisk,
            )
            .await;
            Ok(())
        }
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(not_found(sid)),
        Err(e) => {
            tracing::warn!(session_id = %sid, error = %e, label, "failed to resume session for action");
            Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to open session for {label}: {e}"),
            ))
        }
    }
}

/// `POST /sessions/{sid}/messages` — send a user chat message.
pub(crate) async fn post_send_message(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<SendMessageBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    let meta = authorize_write(&state, &sid, &scope)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();

    // Plan D3: resolve *who spoke* here, because here is the last place that
    // knows it. `scope.caller_uid()` is the Gateway-verified account; the
    // session's own row supplies the two facts the voice rule needs (its
    // initiator, and the Chat whose participants speak as themselves). Past this
    // point the message travels as a `SessionMessage`, which carries no caller.
    //
    // `None` is the ordinary case — the initiator typing into their own session
    // — and leaves the row exactly as it was before this existed.
    let speaker = crate::middleware::domain::conversation::TurnSpeaker::for_write(
        meta.initiator.as_deref(),
        meta.chat_session_id.as_deref(),
        scope.caller_uid().unwrap_or_default(),
        scope.chats(),
    );

    // ADR-038 / ADR-100 Rev. 8: the execution surface's ONLY write path.
    //
    // The session must be **Active** for the turn to land: `dispatch_inbound`
    // hands the message to the in-memory session task, and a session that is
    // only on disk (`Closed`) has no task — the message would be dropped
    // after a 202, silently.
    //
    // `Closed` is not an edge case: ADR-038's `Closed` means "on disk, not in
    // memory", and **every** session is `Closed` right after a Runtime
    // restart, and after an idle eviction. The human is looking at a
    // transcript and typing into it — reopening the session they are
    // looking at is the only honest answer, and it is what
    // `open_pinned_target` used to do for the pinned path before ADR-100
    // Rev. 8 deleted that path. The Desktop's foreground tab re-opens via
    // `POST /sessions/{sid}/open`, but a background tab (restored by
    // `adoptRuntimeTabs` without an open round-trip) and the mobile
    // composer would otherwise lose the message.
    //
    // So the write path opens what it needs, exactly as ADR-038's open
    // state machine does everywhere else: `NotFound` is refused (there is
    // nothing to write into), `Closed` is resumed from disk, `Active` is a
    // no-op.
    open_for_action(&state, &sid, "send").await?;

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "chat_message",
        &sid,
        InboundMessage::ChatMessage {
            content: body.content,
            message_id: body.message_id,
            chat_trigger_row_id: body.chat_trigger_row_id,
            command: body.command,
            params_json: body.params_json,
            // The Gateway verified this caller before proxying, and
            // `authorize_write` above already checked the scope may write this
            // session. It is the one honest answer to "who can answer a card
            // this turn raises in the bound chat" (ADR-100 Rev. 6): the scope
            // the Gateway verified is a fact about the caller, not a hint a
            // client carries about a binding it may not know.
            answerable_by: scope.caller_uid().unwrap_or_default().to_string(),
            speaker,
            // Passed through untouched: the dispatch funnel owns what
            // "interrupt" means and in which order it happens. This handler
            // only answers "may this caller write this session".
            interrupt: body.interrupt,
        },
    )
    .await;
    accepted(&sid, "chat_message", queued)
}

/// Body shared by the three optional-reason actions
/// (`stop` / `continue`). An absent or empty reason is normalized to
/// "user_requested" — the same default the MQTT path used.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct ReasonBody {
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

fn normalize_reason(reason: Option<String>) -> String {
    match reason {
        Some(r) if !r.is_empty() => r,
        _ => "user_requested".to_string(),
    }
}

/// `POST /sessions/{sid}/stop` — interrupt the current generation.
pub(crate) async fn post_stop_session(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<ReasonBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    let reason = normalize_reason(body.map(|Json(b)| b).unwrap_or_default().reason);
    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "stop",
        &sid,
        InboundMessage::Stop { reason },
    )
    .await;
    accepted(&sid, "stop", queued)
}

/// `POST /sessions/{sid}/continue` — resume after an iteration-limit pause.
pub(crate) async fn post_continue_execution(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<ReasonBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;

    let reason = normalize_reason(body.map(|Json(b)| b).unwrap_or_default().reason);
    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "continue_execution",
        &sid,
        InboundMessage::ContinueExecution {
            session_id: sid.clone(),
            reason,
        },
    )
    .await;
    accepted(&sid, "continue_execution", queued)
}

/// `POST /sessions/{sid}/retry` — re-run the last turn in place (plan §D5).
///
/// The button a human presses when a turn ended badly: a failed model, a
/// provider that just started working, a session that went idle on an error.
/// It is a **turn-level** action, so it needs write authority — unlike
/// `/answer` and `/approval`, which only assert that the caller can read the
/// session they are being asked about.
///
/// It carries no content: the turn's words and `message_id` come from the
/// transcript ([`crate::middleware::domain::agent::session::session_task::last_user_row`] when the
/// task holds no memory of the turn, e.g. after a restart), so a retry can
/// never become a second, different question. Changing the model first is a
/// separate `PUT /sessions/{sid}/config` — the two facts stay independent.
pub(crate) async fn post_retry_turn(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;
    // A retry is most often pressed on a session the Runtime has already
    // evicted (that is what "I came back to it later" means), so open first.
    open_for_action(&state, &sid, "retry").await?;

    // Plan §D7: a retry is also the human saying "try again anyway" — they may
    // have topped up the account or added a key, and the negative cache cannot
    // see that happen (it is out-of-band). Clearing it is what keeps a 15-minute
    // verdict from outliving the fix it was waiting for.
    {
        let sm = session_manager(&state).await?;
        sm.lock().await.clear_model_health();
    }

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "retry_turn",
        &sid,
        InboundMessage::RetryTurn {
            session_id: sid.clone(),
        },
    )
    .await;
    accepted(&sid, "retry_turn", queued)
}

/// Body of `POST /sessions/{sid}/approval`.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct ApprovalBody {
    pub(crate) request_id: String,
    pub(crate) approved: bool,
    #[serde(default)]
    pub(crate) allow_all_session: bool,
    #[serde(default)]
    pub(crate) reason: Option<String>,
}

/// `POST /sessions/{sid}/approval` — the user's tool-risk decision.
///
/// This is the endpoint that closes the approval-spoofing hole: over MQTT
/// any client on the broker could publish `approval_decision{approved:
/// true}` into someone else's session. Here the visibility check runs first.
///
/// `authorize_read`, not `authorize_write`: answering a card is not a
/// session mutation (delete / re-share) — it is an inbound answer from a
/// human who can see the question (design 27 §5.5.4). The Gateway's
/// out-of-band card resolve carries the answering human's real uid with
/// the chat-membership set; `is_writable_by` ignores membership, so an
/// ownerless `Members` execution session (what chat routing creates) would
/// 404 every card answer. `is_readable_by` consumes membership and keeps
/// `Private` fail-closed, so the anti-spoofing property stands: an
/// unrelated account still cannot reach a session it cannot read.
pub(crate) async fn post_approval_decision(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<ApprovalBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "approval_decision",
        &sid,
        InboundMessage::ApprovalDecision {
            session_id: sid.clone(),
            request_id: body.request_id,
            approved: body.approved,
            allow_all_session: body.allow_all_session,
            reason: body.reason.filter(|r| !r.is_empty()),
        },
    )
    .await;
    accepted(&sid, "approval_decision", queued)
}

/// Body of `POST /sessions/{sid}/answer`.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct AnswerBody {
    pub(crate) request_id: String,
    pub(crate) answer: String,
}

/// `POST /sessions/{sid}/answer` — answer an `ask_user_question` prompt.
///
/// `authorize_read`, same §5.5.4 rationale as [`post_approval_decision`]:
/// answering a question is not a session mutation, and the request id is
/// an unguessable capability — only a viewer of the session's event stream
/// ever sees it, so "may read the question" is exactly "may answer it".
/// `authorize_write` 404s every chat-card answer because chat-routed
/// execution sessions are ownerless + `Members`, and `is_writable_by`
/// ignores the chat-membership set.
pub(crate) async fn post_question_answer(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<AnswerBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "question_answer",
        &sid,
        InboundMessage::QuestionAnswer {
            session_id: sid.clone(),
            request_id: body.request_id,
            answer: body.answer,
        },
    )
    .await;
    accepted(&sid, "question_answer", queued)
}

/// Body of `POST /sessions/{sid}/cancel-tool`.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct CancelToolBody {
    pub(crate) tool_call_id: String,
}

/// `POST /sessions/{sid}/cancel-tool` — ADR-045: abort one in-flight tool.
///
/// The surrounding iteration continues; the cancelled tool returns a
/// "Cancelled by user" result. An unknown `tool_call_id` is a no-op
/// (race against natural completion).
pub(crate) async fn post_cancel_tool(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<CancelToolBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_write(&state, &sid, &scope)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "cancel_tool",
        &sid,
        InboundMessage::UserOperation(crate::middleware::domain::agent::inbound::UserOp::CancelTool {
            tool_call_id: body.tool_call_id,
        }),
    )
    .await;
    accepted(&sid, "cancel_tool", queued)
}

/// Body of `POST /sessions/{sid}/compress`.
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct CompressBody {
    /// `CompressType` i32: 0 = UNSPECIFIED, 1 = SUMMARY, 2 = TOOL_RESULTS.
    /// The Desktop's context-usage menu sends 1.
    #[serde(default)]
    pub(crate) compress_type: i32,
}

/// `POST /sessions/{sid}/compress` — user-initiated context compression.
///
/// Replaces both the MQTT `compress_action` command and the vestigial
/// `compact_context` one: the latter's SessionTask arm was byte-identical
/// to `CompressAction(CompressSummary)` and had no caller left.
pub(crate) async fn post_compress_action(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    headers: HeaderMap,
    body: Option<Json<CompressBody>>,
) -> Result<StatusCode, ApiError> {
    let scope = scope_from_headers(&headers);
    authorize_compress(&state, &sid, &scope)?;
    let body = body.map(|Json(b)| b).unwrap_or_default();

    // ADR-135 D24: the Chat host session lives in the subagent host's own
    // `SessionManager`, so the primary dispatch channel answers "Session not
    // found" for it. Only `CompressSummary` exists on that side (fold+slide,
    // no cancel, D24) — anything else keeps the primary path.
    if body.compress_type == 1 && is_chat_host(&state, &sid) {
        return compress_chat_host(&state, &sid).await;
    }

    // ADR-038: `Closed` is every session's state after a Runtime restart and
    // after an idle eviction — which is when a human comes back to a long
    // session and presses trim. `dispatch_inbound` hands the action to the
    // in-memory task, so without this the 202 hides a "Session not found".
    // A cancel (type 3) needs no live session and must not revive one.
    if body.compress_type == 1 {
        open_for_action(&state, &sid, "compress").await?;
    }

    let queued = crate::adapter::http::server::dispatch_session_action(
        &state,
        "compress_action",
        &sid,
        InboundMessage::CompressAction {
            session_id: sid.clone(),
            compress_type: body.compress_type,
        },
    )
    .await;
    accepted(&sid, "compress_action", queued)
}

/// Hand a Chat host trim to the subagent host that owns the session.
async fn compress_chat_host(state: &HttpState, sid: &str) -> Result<StatusCode, ApiError> {
    let guard = state.subagent_host.read().await;
    let Some(slot) = guard.as_ref() else {
        return Err(err(StatusCode::CONFLICT, "chat host is not available"));
    };
    // The manager mutex is held across the call by every other consumer
    // (`get_chat_host_resolve`); a trim is rare and short.
    slot.lock()
        .await
        .compress_chat_host_session(sid)
        .await
        .map_err(|e| err(StatusCode::CONFLICT, e))?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One-step send at the HTTP boundary: `interrupt` is tri-state, and absent
    /// means "no choice declared", NOT "queue". The ChatMessage arm resolves it
    /// through `TurnOrigin::Chat.policy().supersedes(..)`, so an omitted field
    /// interrupts exactly like the Intent transport — one absent-default across
    /// both, which is what keeps a producer that omits the field from replaying
    /// the waiting-queue defect on this transport (2026-11-24).
    #[test]
    fn an_omitted_interrupt_declares_nothing_rather_than_asking_to_queue() {
        let chat = acowork_core::intent::TurnOrigin::Chat.policy();

        let absent: SendMessageBody =
            serde_json::from_value(serde_json::json!({ "content": "hi" }))
                .expect("a body without interrupt parses");
        assert_eq!(absent.interrupt, None);
        assert!(
            chat.supersedes(absent.interrupt),
            "absent resolves to the human Chat default: take effect now"
        );

        let queued: SendMessageBody =
            serde_json::from_value(serde_json::json!({ "interrupt": false }))
                .expect("an explicit false parses");
        assert_eq!(queued.interrupt, Some(false));
        assert!(
            !chat.supersedes(queued.interrupt),
            "an explicit false is a person asking to let the run finish"
        );

        let now: SendMessageBody =
            serde_json::from_value(serde_json::json!({ "interrupt": true }))
                .expect("an explicit true parses");
        assert_eq!(now.interrupt, Some(true));
        assert!(chat.supersedes(now.interrupt));
    }

    /// Build a meta straight from JSON so the fixture tracks the real
    /// on-disk shape (and its serde defaults) instead of a literal struct.
    fn meta(owner: Option<&str>) -> SessionMeta {
        let raw = serde_json::json!({
            "version": 1,
            "session_id": "s",
            "agent_id": "a",
            "created_at": "t",
            "last_active_at": "t",
            // Required by the struct (no serde default), like a real meta
            // file written before `message_count` existed.
            "message_count": 0,
        });
        let mut meta: SessionMeta = serde_json::from_value(raw).expect("meta fixture parses");
        meta.initiator = owner.map(str::to_string);
        meta
    }

    /// ADR-076 §决策 4: re-sharing an unclaimed session is an
    /// administrator's call. `authorize_write` lets any account modify
    /// ownerless data (pre-account history, the agent's cold-start
    /// session) — that must not also hand them the share switch, or one
    /// account could hide a shared session from every other.
    #[test]
    fn only_an_admin_may_re_share_an_unowned_session() {
        let alice = SessionScope::user("u-alice");

        assert!(
            may_change_visibility(&meta(Some("u-alice")), &alice),
            "an owner decides their own session's visibility"
        );
        assert!(
            !may_change_visibility(&meta(None), &alice),
            "an unowned session has no owner to decide — not even a reader may"
        );
        assert!(
            may_change_visibility(&meta(None), &SessionScope::Unfiltered),
            "local mode is never blocked"
        );
        assert!(
            may_change_visibility(&meta(None), &SessionScope::admin("u-admin")),
            "the admin variant is the administrator, not Unfiltered — an
             unclaimed session is re-shareable by them (ADR-076 §决策 4)"
        );
    }

    /// ADR-099: `POST /sessions` may bind a new session to a Chat session the
    /// caller belongs to. The check is the Gateway-injected membership set, so
    /// a caller cannot adopt someone else's conversation — and a failed check
    /// costs the binding only, never the creation.
    #[test]
    fn only_a_chat_member_may_bind_a_new_session_to_that_chat() {
        let member = SessionScope::User {
            uid: "u-alice".to_string(),
            chats: vec!["cs-a".to_string(), "cs-b".to_string()],
        };
        assert!(may_bind_chat(&member, "cs-b"), "listed membership binds");
        assert!(
            !may_bind_chat(&member, "cs-other"),
            "someone else's chat does not"
        );

        // A signed-in caller with no injected scope (user service down, or a
        // chat-less account) fails closed — empty is "no membership".
        let no_chats = SessionScope::user("u-alice");
        assert!(!may_bind_chat(&no_chats, "cs-a"));

        // Local mode / admin: no account system to check against.
        assert!(may_bind_chat(&SessionScope::Unfiltered, "cs-a"));
    }

    /// The trim button on the Chat usage menu compresses the Chat host
    /// session. That session is created by the agent, so its `initiator` is
    /// the parent instance id and `authorize_write` refused every account with
    /// a 404 (the click died in a console warn). Its authority is the
    /// account's Chat membership; every execution session keeps the initiator
    /// rule, so the carve-out cannot become a write grant on someone's run.
    #[test]
    fn a_chat_host_is_compressible_by_its_chat_member_not_by_initiator() {
        let mut host = meta(Some("agent-instance-1"));
        host.chat_session_id = Some("cs-group-1".into());
        let member = SessionScope::User {
            uid: "u-alice".to_string(),
            chats: vec!["cs-group-1".to_string()],
        };
        let outsider = SessionScope::User {
            uid: "u-bob".to_string(),
            chats: vec!["cs-other".to_string()],
        };

        assert!(
            !host.is_writable_by(&member),
            "the machine initiator matches no account — that was the bug"
        );
        assert!(may_compress(&host, &member, true), "a Chat member may trim");
        assert!(
            !may_compress(&host, &outsider, true),
            "a non-participant may not"
        );
        assert!(
            !may_compress(&host, &member, false),
            "the same meta read as an execution session gets no carve-out"
        );
        assert!(
            may_compress(&host, &SessionScope::Unfiltered, false),
            "local mode still compresses through the ordinary rule"
        );
    }

    /// ADR-099 / design 27 §8.2: the (`chat_session_id`, `Members`) pair *is*
    /// the group read contract, so a creation request cannot bind a session to
    /// a chat and unilaterally change what that binding means — `public` would
    /// leak the group's task to other chats' readers, `private` would hide it
    /// from the group that owns it. Without a binding the body still wins, and
    /// the response echoes what actually took effect rather than what was asked.
    #[test]
    fn a_chat_binding_outranks_the_requested_visibility() {
        // Bound: nothing to write, `Members` reported, the request dropped.
        for asked in [SessionVisibility::Public, SessionVisibility::Private] {
            let d = visibility_with_binding(Some("cs-a"), Some(asked));
            assert_eq!(d.apply, None, "the binding already stamped Members");
            assert_eq!(d.effective, Some(SessionVisibility::Members));
            assert_eq!(
                d.ignored,
                Some(asked),
                "a refused override must be visible in the log, not silent"
            );
        }

        // Bound with the value the binding implies: a no-op, not a refusal.
        let d = visibility_with_binding(Some("cs-a"), Some(SessionVisibility::Members));
        assert_eq!(d.apply, None);
        assert_eq!(d.effective, Some(SessionVisibility::Members));
        assert_eq!(d.ignored, None);

        // Not bound (creation-time override of ADR-076 §决策 4): as asked.
        let d = visibility_with_binding(None, Some(SessionVisibility::Public));
        assert_eq!(
            d,
            VisibilityDecision {
                apply: Some(SessionVisibility::Public),
                effective: Some(SessionVisibility::Public),
                ignored: None,
            }
        );

        // No preference at all: no write, and nothing claimed in the echo.
        assert_eq!(
            visibility_with_binding(None, None),
            VisibilityDecision {
                apply: None,
                effective: None,
                ignored: None,
            }
        );
        // A binding, on the other hand, *is* a state worth echoing.
        assert_eq!(
            visibility_with_binding(Some("cs-a"), None).effective,
            Some(SessionVisibility::Members)
        );
    }

    /// The wire contract: `chat_session_id` is additive — an old client body
    /// still deserialises, and whitespace counts as absent.
    #[test]
    fn create_session_body_chat_field_is_optional() {
        let legacy: CreateSessionBody =
            serde_json::from_value(serde_json::json!({ "workspace_id": "w-1" })).unwrap();
        assert_eq!(legacy.chat_session_id, None);

        let with_chat: CreateSessionBody = serde_json::from_value(serde_json::json!({
            "chat_session_id": "cs-a"
        }))
        .unwrap();
        assert_eq!(with_chat.chat_session_id.as_deref(), Some("cs-a"));

        // The handler trims then filters empty, so `"  "` binds nothing.
        let blank: CreateSessionBody =
            serde_json::from_value(serde_json::json!({ "chat_session_id": "  " })).unwrap();
        assert_eq!(
            blank
                .chat_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            None
        );
    }

    /// `DELETE /sessions` (clear-all) must only remove sessions the caller
    /// may write to — the same predicate single-session DELETE enforces.
    #[test]
    fn clear_all_only_targets_writable_sessions() {
        let rows: Vec<(String, SessionMeta)> = [
            ("mine", Some("u-alice")),
            ("theirs", Some("u-bob")),
            ("unowned", None),
        ]
        .into_iter()
        .map(|(sid, owner)| (sid.to_string(), meta(owner)))
        .collect();

        let alice = SessionScope::user("u-alice");
        let mut ids = clearable_session_ids(&rows, &alice);
        ids.sort();
        assert_eq!(ids, vec!["mine", "unowned"], "own + unclaimed, not other users'");

        // Admin / local mode clears everything.
        assert_eq!(
            clearable_session_ids(&rows, &SessionScope::Unfiltered).len(),
            rows.len()
        );
    }
}
