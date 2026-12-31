//! Session shell — Host session meta store + HTTP; turn path is vendor glue.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use acowork_core::protocol::ContextUsageInfo;
use acowork_core::providers::traits::UsageInfo;
use acowork_core::session_meta::{SessionMeta, SessionMetaStore, SessionTokens, TitleSource};
use std::io::Write;
use acowork_runtime::middleware::domain::workspace::git_query_impl::RuntimeGitQueryService;
use acowork_runtime::middleware::domain::workspace::workspace_mutation_impl::RuntimeWorkspaceMutationService;
use acowork_runtime::middleware::domain::workspace::workspace_query_impl::RuntimeWorkspaceQueryService;
use acowork_runtime::service::workspace_query::WorkspaceQueryService;
use acowork_sqlite::{SqliteSessionMetaStore, SqliteStore};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::event::PlatformEvent;
use crate::platform::SessionEventBus;
use crate::session::{
    clear_provider_handle, permission_gate, SessionLaneTable, SessionSupervisor, TurnRequest,
};

#[derive(Clone)]
pub struct SessionShellConfig {
    pub agent_id: String,
    pub instance_id: String,
    pub work_dir: PathBuf,
    pub package_dir: Option<PathBuf>,
}

pub struct SessionShell {
    pub agent_id: String,
    pub work_dir: PathBuf,
    pub meta: Arc<SqliteSessionMetaStore>,
    pub active: Mutex<HashSet<String>>,
    pub workspace_query: Arc<Mutex<RuntimeWorkspaceQueryService>>,
    pub workspace_mutation: Arc<Mutex<RuntimeWorkspaceMutationService>>,
    pub git_query: Arc<Mutex<RuntimeGitQueryService>>,
    /// Hot cache of transcript lines; authoritative copy is
    /// `conversations/{sid}.jsonl` (reloaded after process restart).
    pub transcripts: Mutex<HashMap<String, Vec<serde_json::Value>>>,
    seq: Mutex<HashMap<String, u64>>,
    /// Process-lifetime agent totals (ADR-028) for context_usage pushes.
    pub agent_tokens: Mutex<SessionTokens>,
    /// In-flight vendor turns (any Host session). Runtime switch must wait for 0.
    pub turns_in_flight: AtomicUsize,
}

impl SessionShell {
    pub fn open(cfg: SessionShellConfig) -> anyhow::Result<Arc<Self>> {
        std::fs::create_dir_all(cfg.work_dir.join("conversations"))?;
        std::fs::create_dir_all(cfg.work_dir.join("config"))?;
        let sqlite_path = cfg.work_dir.join("memory").join("private.sqlite");
        let store = Arc::new(SqliteStore::open_dim_agnostic(&sqlite_path)?);
        let meta = Arc::new(SqliteSessionMetaStore::new(store));

        let query = Arc::new(Mutex::new(if let Some(pkg) = cfg.package_dir.clone() {
            RuntimeWorkspaceQueryService::new_with_package_dir(
                cfg.work_dir.clone(),
                cfg.agent_id.clone(),
                pkg,
            )
        } else {
            RuntimeWorkspaceQueryService::new(cfg.work_dir.clone(), cfg.agent_id.clone())
        }));

        let mutation = Arc::new(Mutex::new(if let Some(pkg) = cfg.package_dir.clone() {
            RuntimeWorkspaceMutationService::new_with_package_dir(cfg.work_dir.clone(), pkg)
        } else {
            RuntimeWorkspaceMutationService::new(cfg.work_dir.clone())
        }));

        let git = Arc::new(Mutex::new(RuntimeGitQueryService::new(
            cfg.work_dir.clone(),
            cfg.agent_id.clone(),
        )));

        Ok(Arc::new(Self {
            agent_id: cfg.agent_id,
            work_dir: cfg.work_dir,
            meta,
            active: Mutex::new(HashSet::new()),
            workspace_query: query,
            workspace_mutation: mutation,
            git_query: git,
            transcripts: Mutex::new(HashMap::new()),
            seq: Mutex::new(HashMap::new()),
            agent_tokens: Mutex::new(SessionTokens::default()),
            turns_in_flight: AtomicUsize::new(0),
        }))
    }

    /// True while any vendor turn is running — block cold runtime switch.
    pub fn is_turn_busy(&self) -> bool {
        self.turns_in_flight.load(Ordering::SeqCst) > 0
    }

    fn conversation_path(&self, sid: &str) -> PathBuf {
        self.work_dir
            .join("conversations")
            .join(format!("{sid}.jsonl"))
    }

    /// Load JSONL into the hot cache once per process (empty file → empty vec).
    async fn ensure_transcript_loaded(&self, sid: &str) {
        {
            let t = self.transcripts.lock().await;
            if t.contains_key(sid) {
                return;
            }
        }
        let loaded = read_transcript_jsonl(&self.conversation_path(sid));
        let mut t = self.transcripts.lock().await;
        t.entry(sid.to_string()).or_insert(loaded);
    }

    /// Append one Host-shaped conversation row to memory + durable JSONL.
    async fn append_transcript(&self, sid: &str, entry: serde_json::Value) {
        self.ensure_transcript_loaded(sid).await;
        {
            let mut t = self.transcripts.lock().await;
            t.entry(sid.to_string()).or_default().push(entry.clone());
        }
        append_transcript_jsonl_line(&self.conversation_path(sid), &entry);
    }

    fn generate_session_id() -> String {
        let now = chrono::Local::now();
        let timestamp = now.format("%Y%m%d_%H%M%S");
        let short = &uuid::Uuid::new_v4().to_string()[..6];
        format!("{timestamp}_{short}")
    }

    async fn next_seq(&self, sid: &str) -> u64 {
        let mut map = self.seq.lock().await;
        let e = map.entry(sid.to_string()).or_insert(0);
        *e += 1;
        *e
    }
}

#[derive(Clone)]
struct SessionHttpState {
    shell: Arc<SessionShell>,
    lanes: Arc<SessionLaneTable>,
    bus: Option<Arc<SessionEventBus>>,
    profile_id: String,
}

pub fn session_router(
    shell: Arc<SessionShell>,
    supervisor: Arc<SessionSupervisor>,
    bus: Option<Arc<SessionEventBus>>,
    profile_id: String,
    work_dir: PathBuf,
) -> Router {
    let conversations = work_dir.join("conversations");
    let lanes = SessionLaneTable::new(supervisor, conversations);
    // Wire Host-mediated ACP permission → MQTT card → POST /approval.
    permission_gate().set_bus(bus.clone());
    let state = SessionHttpState {
        shell,
        lanes,
        bus,
        profile_id,
    };
    Router::new()
        .route("/sessions", get(list_sessions).post(create_session).delete(clear_sessions))
        .route("/sessions/latest", get(latest_session))
        .route("/sessions/{sid}", get(get_session).delete(delete_session))
        .route("/sessions/{sid}/open", post(open_session))
        .route("/sessions/{sid}/close", post(close_session))
        .route("/sessions/{sid}/config", get(get_config).put(put_config))
        // Desktop `setSessionWorkspace` — not the config path (ADR-076).
        .route("/sessions/{sid}/workspace", axum::routing::put(put_workspace))
        .route("/sessions/{sid}/messages", get(get_messages).post(send_message))
        .route("/sessions/{sid}/stop", post(stop_turn))
        .route("/sessions/{sid}/approval", post(post_approval))
        .route("/model", get(list_models))
        .route("/chat-usage/{sid}", get(empty_usage))
        .with_state(state)
}

fn caller_uid(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-acowork-user-id")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty() && *s != "*")
        .map(str::to_string)
}

#[derive(Deserialize, Default)]
struct ListQuery {
    page: Option<u32>,
    size: Option<u32>,
    active: Option<bool>,
}

#[derive(Deserialize, Default)]
struct CreateBody {
    workspace_id: Option<String>,
    chat_session_id: Option<String>,
    model: Option<String>,
    provider: Option<String>,
}

#[derive(Deserialize, Default)]
struct SendBody {
    #[serde(default)]
    content: String,
    #[serde(default)]
    message_id: String,
    /// ADR-046: JSON string with `attached_items` (uploads + workspace refs).
    #[serde(default)]
    params_json: String,
}

#[derive(Deserialize)]
struct SetWorkspaceBody {
    workspace_id: String,
}

fn meta_to_summary(meta: &SessionMeta, is_active: bool, can_write: bool) -> serde_json::Value {
    serde_json::json!({
        "session_id": meta.session_id,
        "title": meta.title,
        "created_at": meta.created_at,
        "last_active_at": meta.last_active_at,
        "message_count": meta.message_count,
        "workspace_id": meta.workspace_id,
        "model": meta.model,
        "provider": meta.provider,
        "visibility": meta.visibility,
        "initiator": meta.initiator,
        "can_write": can_write,
        "authority": if can_write { "owner" } else { "read_only" },
        "config_fields": [],
        "chat_session_id": meta.chat_session_id,
        "is_active": is_active,
        "status": if is_active { serde_json::json!({"status":"idle"}) } else { serde_json::Value::Null },
    })
}

async fn list_sessions(
    State(state): State<SessionHttpState>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> impl IntoResponse {
    let page = q.page.unwrap_or(1).max(1);
    let size = q.size.unwrap_or(20).clamp(1, 200);
    let active_only = q.active.unwrap_or(false);
    let uid = caller_uid(&headers);

    let mut all = state.shell.meta.list_recent(500).unwrap_or_default();
    let active = state.shell.active.lock().await;
    if active_only {
        all.retain(|m| active.contains(&m.session_id));
    }
    // Newest first
    all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    let total = all.len();
    let start = ((page - 1) * size) as usize;
    let page_slice: Vec<_> = all.into_iter().skip(start).take(size as usize).collect();
    let sessions: Vec<_> = page_slice
        .iter()
        .map(|m| {
            let can_write = uid
                .as_deref()
                .map(|u| m.initiator.as_deref() == Some(u) || m.initiator.is_none())
                .unwrap_or(true);
            meta_to_summary(m, active.contains(&m.session_id), can_write)
        })
        .collect();
    let total_pages = if total == 0 {
        0
    } else {
        (total as u32).div_ceil(size)
    };
    Json(serde_json::json!({
        "sessions": sessions,
        "total_count": total,
        "total_pages": total_pages,
        "page": page,
        "size": size,
    }))
}

async fn create_session(
    State(state): State<SessionHttpState>,
    headers: HeaderMap,
    body: Option<Json<CreateBody>>,
) -> impl IntoResponse {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let sid = SessionShell::generate_session_id();
    let now = chrono::Utc::now().to_rfc3339();
    let initiator = caller_uid(&headers);
    let meta = SessionMeta {
        version: 3,
        session_id: sid.clone(),
        agent_id: state.shell.agent_id.clone(),
        created_at: now.clone(),
        initiator: initiator.clone(),
        visibility: None,
        chat_session_id: body
            .chat_session_id
            .filter(|s| !s.trim().is_empty()),
        panel_root: None,
        aware_users: Vec::new(),
        interveners: Vec::new(),
        title: None,
        title_source: None,
        workspace_id: body
            .workspace_id
            .or_else(|| Some("__agent_home__".into())),
        model: body.model,
        provider: body.provider,
        account_id: None,
        reasoning_effort: None,
        temperature: None,
        context_window: None,
        shell_approval_threshold: None,
        todos: None,
        tool_policy: None,
        message_count: 0,
        last_active_at: now.clone(),
        tokens: None,
        model_usage: None,
        llm_call_counter: None,
        perf: None,
        model_ratio: None,
        last_compaction_offset: None,
        corrupted: false,
    };

    if let Err(e) = state.shell.meta.upsert(&meta) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response();
    }

    // Touch empty conversation file so Host-shaped paths exist.
    let conv = state.shell.work_dir.join("conversations").join(format!("{sid}.jsonl"));
    let _ = std::fs::File::create(&conv);

    state.shell.active.lock().await.insert(sid.clone());
    state.shell.transcripts.lock().await.insert(sid.clone(), Vec::new());

    if let Some(bus) = &state.bus {
        bus.publish_session_created(&sid).await;
        bus.publish_session_state(&sid, r#"{"status":"idle"}"#, 0)
            .await;
    }

    (
        StatusCode::CREATED,
        Json(serde_json::json!({
            "session_id": sid,
            "created_at": now,
            "initiator": initiator,
            "visibility": null,
            "chat_session_id": meta.chat_session_id,
        })),
    )
        .into_response()
}

async fn open_session(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    let Some(meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };
    state.shell.ensure_transcript_loaded(&sid).await;
    state.shell.active.lock().await.insert(sid.clone());
    if let Some(bus) = &state.bus {
        bus.publish_session_state(&sid, r#"{"status":"idle"}"#, meta.message_count)
            .await;
        bus.publish_session_config(
            &sid,
            meta.workspace_id.as_deref().unwrap_or("__agent_home__"),
            meta.title.as_deref(),
            meta.model.as_deref(),
            meta.provider.as_deref(),
            meta.context_window,
        )
        .await;
    }
    Json(serde_json::json!({
        "session_id": sid,
        "status": "resumed_from_disk",
        "model": meta.model,
        "provider": meta.provider,
        "last_active_at": meta.last_active_at,
    }))
    .into_response()
}

async fn close_session(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    state.shell.active.lock().await.remove(&sid);
    // Keep provider handle on disk for resume; drop the live process.
    state.lanes.drop_lane(&sid).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn delete_session(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    state.shell.active.lock().await.remove(&sid);
    state.lanes.drop_lane(&sid).await;
    let _ = state.shell.meta.delete(&sid);
    state.shell.transcripts.lock().await.remove(&sid);
    let conv_dir = state.shell.work_dir.join("conversations");
    let _ = std::fs::remove_file(conv_dir.join(format!("{sid}.jsonl")));
    clear_provider_handle(&conv_dir, &sid);
    StatusCode::NO_CONTENT.into_response()
}

async fn clear_sessions(State(state): State<SessionHttpState>) -> impl IntoResponse {
    state.lanes.drop_all().await;
    let all = state.shell.meta.list_recent(10_000).unwrap_or_default();
    let conv_dir = state.shell.work_dir.join("conversations");
    for m in all {
        let _ = state.shell.meta.delete(&m.session_id);
        let _ = std::fs::remove_file(conv_dir.join(format!("{}.jsonl", m.session_id)));
        clear_provider_handle(&conv_dir, &m.session_id);
    }
    state.shell.active.lock().await.clear();
    state.shell.transcripts.lock().await.clear();
    StatusCode::NO_CONTENT.into_response()
}

async fn get_session(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    let Some(meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };
    let is_active = state.shell.active.lock().await.contains(&sid);
    Json(serde_json::json!({
        "session_id": meta.session_id,
        "created_at": meta.created_at,
        "last_active_at": meta.last_active_at,
        "message_count": meta.message_count,
        "live_state": if is_active {
            Some(serde_json::json!({
                "status": {"status":"idle"},
                "model": meta.model,
                "provider": meta.provider,
            }))
        } else {
            None
        },
    }))
    .into_response()
}

async fn get_config(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    let Some(meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };
    Json(serde_json::json!({
        "session_id": sid,
        "model": meta.model,
        "provider": meta.provider,
        "workspace_id": meta.workspace_id.clone().unwrap_or_else(|| "__agent_home__".into()),
        "reasoning_effort": meta.reasoning_effort,
        "temperature": meta.temperature,
        "title": meta.title,
        "account_id": meta.account_id,
        "context_window": meta.context_window,
    }))
    .into_response()
}

async fn put_config(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let Some(mut meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };
    if let Some(t) = body.get("title").and_then(|v| v.as_str()) {
        meta.title = Some(t.to_string());
    }
    if let Some(w) = body.get("workspace_id").and_then(|v| v.as_str()) {
        meta.workspace_id = Some(w.to_string());
    }
    // ADR-074: `0` / null clears the override; out-of-range → 400.
    if body.get("context_window").is_some() {
        match parse_context_window_delta(body.get("context_window")) {
            Ok(parsed) => meta.context_window = parsed,
            Err(msg) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": msg })),
                )
                    .into_response();
            }
        }
    }
    meta.last_active_at = chrono::Utc::now().to_rfc3339();
    let _ = state.shell.meta.upsert(&meta);
    if let Some(bus) = &state.bus {
        bus.publish_session_config(
            &sid,
            meta.workspace_id.as_deref().unwrap_or("__agent_home__"),
            meta.title.as_deref(),
            meta.model.as_deref(),
            meta.provider.as_deref(),
            meta.context_window,
        )
        .await;
        // When an override is set, rebase the gauge denominator immediately.
        // On clear, leave the last vendor-reported size until the next
        // usage_update (we do not persist ACP `size` separately).
        if meta.context_window.is_some() {
            let ctx = usage_snapshot_for_meta(&meta, &state.shell).await;
            bus.publish_context_usage(&sid, &ctx).await;
        }
    }
    Json(serde_json::json!({ "ok": true })).into_response()
}

/// `PUT /sessions/{sid}/workspace` — Desktop workspace switch (ADR-076).
async fn put_workspace(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
    Json(body): Json<SetWorkspaceBody>,
) -> impl IntoResponse {
    let Some(mut meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };
    let ws = if body.workspace_id.trim().is_empty() {
        "__agent_home__".to_string()
    } else {
        body.workspace_id.clone()
    };
    meta.workspace_id = Some(ws.clone());
    meta.last_active_at = chrono::Utc::now().to_rfc3339();
    let _ = state.shell.meta.upsert(&meta);
    if let Some(bus) = &state.bus {
        bus.publish_session_config(
            &sid,
            &ws,
            meta.title.as_deref(),
            meta.model.as_deref(),
            meta.provider.as_deref(),
            meta.context_window,
        )
        .await;
    }
    Json(serde_json::json!({
        "session_id": sid,
        "workspace_id": ws,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct MessagesQuery {
    limit: Option<u32>,
    #[serde(default)]
    groups: Option<String>,
    #[serde(default)]
    tail: Option<bool>,
    offset: Option<u64>,
}

async fn get_messages(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
    Query(q): Query<MessagesQuery>,
) -> impl IntoResponse {
    if state.shell.meta.get(&sid).ok().flatten().is_none() {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    }
    state.shell.ensure_transcript_loaded(&sid).await;
    let msgs = state
        .shell
        .transcripts
        .lock()
        .await
        .get(&sid)
        .cloned()
        .unwrap_or_default();
    let total = msgs.len() as u64;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = if q.tail.unwrap_or(false) {
        total.saturating_sub(limit as u64)
    } else {
        q.offset.unwrap_or(0)
    };
    let slice: Vec<_> = msgs
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .collect();
    let count = slice.len();
    Json(serde_json::json!({
        "session_id": sid,
        "messages": slice,
        "offset": offset,
        "limit": limit,
        "total": total,
        "count": count,
        "grouped": q.groups.as_deref() == Some("stub"),
    }))
    .into_response()
}

async fn send_message(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
    headers: HeaderMap,
    body: Option<Json<SendBody>>,
) -> impl IntoResponse {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    let Some(mut meta) = state.shell.meta.get(&sid).ok().flatten() else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({"error":"no_session"})))
            .into_response();
    };

    let user_mid = if body.message_id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        body.message_id.clone()
    };
    let content = body.content.clone();
    let turn_message = append_attached_items_context(&content, &body.params_json);
    let _ = caller_uid(&headers);

    // First-message title (Host-shaped heuristic) so the session list leaves
    // "Untitled session" without waiting for a vendor LLM title job.
    let mut title_changed = false;
    if !meta.title_is_user_owned()
        && meta
            .title
            .as_ref()
            .map(|t| t.trim().is_empty())
            .unwrap_or(true)
    {
        let derived = derive_session_title(&content);
        if !derived.is_empty() {
            meta.title = Some(derived);
            meta.title_source = Some(TitleSource::Generated);
            title_changed = true;
        }
    }

    // Activate + busy status
    state.shell.active.lock().await.insert(sid.clone());
    if let Some(bus) = &state.bus {
        bus.publish_session_state(&sid, r#"{"status":"llm_awaiting_first_chunk"}"#, meta.message_count)
            .await;
        let seq = state.shell.next_seq(&sid).await;
        bus.publish_record_complete(
            &sid, "user", &user_mid, &content, seq, "", "", false, Some(&user_mid), Some(false),
        )
        .await;
        if title_changed {
            bus.publish_session_config(
                &sid,
                meta.workspace_id.as_deref().unwrap_or("__agent_home__"),
                meta.title.as_deref(),
                meta.model.as_deref(),
                meta.provider.as_deref(),
                meta.context_window,
            )
            .await;
        }
    }

    // Host ConversationEntry shape (`id`, not `message_id`) so Desktop
    // `loadSessionMessages` dedupes against MQTT record_complete / optimistic.
    state
        .shell
        .append_transcript(
            &sid,
            serde_json::json!({
                "id": user_mid,
                "role": "user",
                "content": content,
                "ts": chrono::Utc::now().to_rfc3339(),
            }),
        )
        .await;
    // Attachment system rows with Desktop `clientId` for optimistic reconcile.
    for entry in attached_item_entries(&body.params_json) {
        state.shell.append_transcript(&sid, entry).await;
    }

    let _ = state.shell.meta.upsert(&meta);

    // Resolve selected workspace → ACP cwd + Host access (not always Agent Home).
    let workspace = resolve_turn_workspace(&state.shell, &meta).await;

    // Run vendor turn asynchronously so HTTP returns quickly (Host returns 202).
    let shell = state.shell.clone();
    let lanes = state.lanes.clone();
    let bus = state.bus.clone();
    let profile_id = state.profile_id.clone();
    let sid_spawn = sid.clone();

    tokio::spawn(async move {
        if let Err(e) = run_vendor_turn(
            shell,
            lanes,
            bus,
            profile_id,
            workspace,
            sid_spawn,
            turn_message,
            meta.message_count,
        )
        .await
        {
            tracing::error!(error = %e, "external turn failed");
        }
    });

    meta.message_count += 1;
    meta.last_active_at = chrono::Utc::now().to_rfc3339();
    let _ = state.shell.meta.upsert(&meta);

    StatusCode::ACCEPTED.into_response()
}

/// Resolved Host workspace path + access for one vendor turn.
struct TurnWorkspace {
    path: PathBuf,
    /// `"read-only"` | `"read-write"`.
    access: String,
}

/// Map session `workspace_id` to a filesystem path + Host access for ACP.
async fn resolve_turn_workspace(shell: &SessionShell, meta: &SessionMeta) -> TurnWorkspace {
    let ws_id = meta
        .workspace_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("__agent_home__");
    if ws_id == "__agent_home__" || ws_id == "__package_root__" {
        return TurnWorkspace {
            path: shell.work_dir.clone(),
            access: "read-write".into(),
        };
    }
    let list = {
        let q = shell.workspace_query.lock().await;
        q.list_workspaces().await.ok()
    };
    if let Some(resp) = list {
        for entry in resp.workspaces {
            let id = entry.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id == ws_id
                && let Some(path) = entry.get("path").and_then(|v| v.as_str())
            {
                let p = PathBuf::from(path);
                if p.is_dir() {
                    let access = entry
                        .get("access")
                        .and_then(|v| v.as_str())
                        .unwrap_or("read-write")
                        .to_string();
                    return TurnWorkspace { path: p, access };
                }
            }
        }
    }
    tracing::warn!(
        workspace_id = %ws_id,
        "external turn: workspace id not found — falling back to Agent Home"
    );
    TurnWorkspace {
        path: shell.work_dir.clone(),
        access: "read-write".into(),
    }
}

/// Host-shaped `system` attachment rows so GET `/messages` reconciles
/// optimistic chips (same `id` = wire `clientId`).
fn attached_item_entries(params_json: &str) -> Vec<serde_json::Value> {
    let mut entries = Vec::new();
    if params_json.trim().is_empty() {
        return entries;
    }
    let Ok(params) = serde_json::from_str::<serde_json::Value>(params_json) else {
        return entries;
    };
    let Some(items) = params.get("attached_items").and_then(|v| v.as_array()) else {
        return entries;
    };
    let now = chrono::Utc::now().to_rfc3339();
    for item in items {
        let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let client_id = item
            .get("clientId")
            .or_else(|| item.get("client_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let (content, metadata) = match ty {
            "file_upload" => {
                let filename = item
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("file");
                let format = item.get("format").and_then(|v| v.as_str()).unwrap_or("");
                let document_id = item
                    .get("documentId")
                    .or_else(|| item.get("document_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let size_bytes = item
                    .get("sizeBytes")
                    .or_else(|| item.get("size_bytes"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                (
                    format!("Uploaded file: {filename} ({format}, {size_bytes} bytes)"),
                    serde_json::json!({
                        "type": "file_upload",
                        "document_id": document_id,
                        "filename": filename,
                        "format": format,
                        "size_bytes": size_bytes,
                    }),
                )
            }
            "image_upload" => {
                let filename = item
                    .get("filename")
                    .and_then(|v| v.as_str())
                    .unwrap_or("image");
                let format = item.get("format").and_then(|v| v.as_str()).unwrap_or("");
                let document_id = item
                    .get("documentId")
                    .or_else(|| item.get("document_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let size_bytes = item
                    .get("sizeBytes")
                    .or_else(|| item.get("size_bytes"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let mut meta = serde_json::json!({
                    "type": "image_upload",
                    "document_id": document_id,
                    "filename": filename,
                    "format": format,
                    "size_bytes": size_bytes,
                });
                if let Some(w) = item.get("width").and_then(|v| v.as_u64()) {
                    meta["width"] = serde_json::json!(w);
                }
                if let Some(h) = item.get("height").and_then(|v| v.as_u64()) {
                    meta["height"] = serde_json::json!(h);
                }
                (
                    format!("Uploaded image: {filename} ({format}, {size_bytes} bytes)"),
                    meta,
                )
            }
            "attached_file" => {
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("file");
                let abs_path = item
                    .get("absPath")
                    .or_else(|| item.get("abs_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                (
                    format!("Attached file: {name}"),
                    serde_json::json!({
                        "type": "attached_file",
                        "abs_path": abs_path,
                        "name": name,
                    }),
                )
            }
            "attached_selection" => {
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("selection");
                let abs_path = item
                    .get("absPath")
                    .or_else(|| item.get("abs_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let start = item
                    .get("startLine")
                    .or_else(|| item.get("start_line"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1);
                let end = item
                    .get("endLine")
                    .or_else(|| item.get("end_line"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(start);
                (
                    format!("Attached selection: {name} (L{start}-L{end})"),
                    serde_json::json!({
                        "type": "attached_selection",
                        "abs_path": abs_path,
                        "name": name,
                        "start_line": start,
                        "end_line": end,
                    }),
                )
            }
            "attached_folder" => {
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("folder");
                let abs_path = item
                    .get("absPath")
                    .or_else(|| item.get("abs_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                (
                    format!("Attached folder: {name}"),
                    serde_json::json!({
                        "type": "attached_folder",
                        "abs_path": abs_path,
                        "name": name,
                    }),
                )
            }
            _ => continue,
        };
        entries.push(serde_json::json!({
            "id": client_id,
            "role": "system",
            "content": content,
            "metadata": metadata,
            "ts": now,
        }));
    }
    entries
}

/// Surface ADR-046 attachments to the vendor as readable path hints (ACP has
/// no Host attachment store). Uploads land under `<agent_home>/files/`.
fn append_attached_items_context(content: &str, params_json: &str) -> String {
    if params_json.trim().is_empty() {
        return content.to_string();
    }
    let Ok(params) = serde_json::from_str::<serde_json::Value>(params_json) else {
        return content.to_string();
    };
    let Some(items) = params.get("attached_items").and_then(|v| v.as_array()) else {
        return content.to_string();
    };
    if items.is_empty() {
        return content.to_string();
    }
    let mut lines = Vec::new();
    for item in items {
        let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        match ty {
            "file_upload" | "image_upload" => {
                let name = item
                    .get("filename")
                    .or_else(|| item.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("file");
                let doc = item
                    .get("documentId")
                    .or_else(|| item.get("document_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                lines.push(format!(
                    "- uploaded {name} (document_id={doc}; under Agent Home files/)"
                ));
            }
            "attached_file" | "attached_selection" => {
                let path = item
                    .get("absPath")
                    .or_else(|| item.get("abs_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(path);
                lines.push(format!("- file {name}: {path}"));
            }
            "attached_folder" => {
                let path = item
                    .get("absPath")
                    .or_else(|| item.get("abs_path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let name = item.get("name").and_then(|v| v.as_str()).unwrap_or(path);
                lines.push(format!("- folder {name}: {path}"));
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return content.to_string();
    }
    format!(
        "{content}\n\n[Attached context — read these paths with your tools]\n{}",
        lines.join("\n")
    )
}

fn status_streaming(message_id: &str) -> String {
    format!(
        r#"{{"status":"llm_streaming","detail":{{"message_id":"{}"}}}}"#,
        message_id
    )
}

/// ADR-074 bounds (mirrored from Host `session_config` — keep in sync).
const CONTEXT_WINDOW_FLOOR: u64 = 8_192;
const CONTEXT_WINDOW_CEILING: u64 = 4_194_304;

fn is_valid_context_window(n: u64) -> bool {
    (CONTEXT_WINDOW_FLOOR..=CONTEXT_WINDOW_CEILING).contains(&n)
}

/// Wire delta: absent key is handled by caller; `0` / null clears; else validate.
fn parse_context_window_delta(v: Option<&serde_json::Value>) -> Result<Option<u64>, String> {
    let Some(v) = v else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(n) = v.as_u64() else {
        return Err("context_window must be a non-negative integer".into());
    };
    if n == 0 {
        return Ok(None);
    }
    if !is_valid_context_window(n) {
        return Err(format!(
            "context_window out of valid range: {n}. Valid: {CONTEXT_WINDOW_FLOOR}..={CONTEXT_WINDOW_CEILING} (0 = clear override)"
        ));
    }
    Ok(Some(n))
}

fn effective_context_window(meta_override: Option<u64>, vendor_size: u64) -> u64 {
    if let Some(n) = meta_override.filter(|n| is_valid_context_window(*n)) {
        return n;
    }
    if vendor_size > 0 {
        return vendor_size;
    }
    128_000
}

async fn usage_snapshot_for_meta(meta: &SessionMeta, shell: &SessionShell) -> ContextUsageInfo {
    let tokens = meta.tokens.clone().unwrap_or_default();
    let agent = shell.agent_tokens.lock().await.clone();
    let window = effective_context_window(meta.context_window, 0);
    let display_input = tokens.last_input;
    let display_output = tokens.last_output;
    let usage_percent = if window > 0 {
        ((display_input as f64 / window as f64) * 100.0).clamp(0.0, 100.0) as u8
    } else {
        0
    };
    ContextUsageInfo {
        context_window: window,
        input_tokens: display_input,
        output_tokens: display_output,
        total_tokens: display_input.saturating_add(display_output),
        max_input_tokens: None,
        usable_context: window.saturating_sub(display_input),
        usage_percent,
        total_input_tokens: Some(tokens.total_input),
        total_output_tokens: Some(tokens.total_output),
        agent_total_input_tokens: Some(agent.total_input),
        agent_total_output_tokens: Some(agent.total_output),
        cache_read_tokens: if tokens.last_cache_read > 0 {
            Some(tokens.last_cache_read)
        } else {
            None
        },
        cache_write_tokens: if tokens.last_cache_write > 0 {
            Some(tokens.last_cache_write)
        } else {
            None
        },
        total_cache_read_tokens: Some(tokens.total_cache_read),
        total_cache_write_tokens: Some(tokens.total_cache_write),
        agent_total_cache_read_tokens: Some(agent.total_cache_read),
        agent_total_cache_write_tokens: Some(agent.total_cache_write),
        sections: None,
        iteration: None,
        avg_tps: None,
        avg_ttft_ms: None,
    }
}

fn status_tools(names: &[String]) -> String {
    let tools: Vec<String> = names
        .iter()
        .map(|n| format!("\"{}\"", n.replace('"', "\\\"")))
        .collect();
    format!(
        r#"{{"status":"tool_executing","detail":{{"tools":[{}]}}}}"#,
        tools.join(",")
    )
}

/// Live MQTT projection state for one vendor turn.
struct LiveTurnProj {
    text: String,
    thought: String,
    thought_open: bool,
    stream_seq: Option<u64>,
    thought_seq: Option<u64>,
    open_tools: Vec<String>,
    explore_block: String,
    assistant_mid: String,
    thought_mid: String,
    ended_error: bool,
    message_count: u64,
    /// Running session token totals (loaded from meta at turn start).
    session_tokens: SessionTokens,
    context_window: u64,
    /// Last published usage snapshot (also attached to later session_state).
    last_usage: Option<ContextUsageInfo>,
    /// Current status JSON so usage republishes don't reset the phase.
    status_json: String,
}

impl LiveTurnProj {
    async fn flush_thought(
        &mut self,
        shell: &SessionShell,
        bus: Option<&SessionEventBus>,
        sid: &str,
    ) {
        if !self.thought_open || self.thought.is_empty() {
            self.thought_open = false;
            return;
        }
        if let Some(bus) = bus {
            let seq = shell.next_seq(sid).await;
            bus.publish_record_complete(
                sid,
                "thought",
                &self.thought_mid,
                &self.thought,
                seq,
                "",
                "",
                false,
                Some(&self.explore_block),
                Some(true),
            )
            .await;
        }
        shell
            .append_transcript(
                sid,
                serde_json::json!({
                    "id": self.thought_mid,
                    "role": "thought",
                    "content": self.thought,
                    "ts": chrono::Utc::now().to_rfc3339(),
                }),
            )
            .await;
        self.thought_open = false;
        self.thought.clear();
        self.thought_mid = uuid::Uuid::new_v4().to_string();
        self.thought_seq = None;
    }

    async fn on_event(
        &mut self,
        shell: &SessionShell,
        bus: Option<&SessionEventBus>,
        sid: &str,
        ev: PlatformEvent,
    ) {
        match ev {
            PlatformEvent::ReasoningDelta { text: delta } => {
                if delta.is_empty() {
                    return;
                }
                self.thought_open = true;
                self.thought.push_str(&delta);
                if let Some(bus) = bus {
                    self.publish_status(Some(bus), sid, r#"{"status":"thinking"}"#)
                        .await;
                    if self.thought_seq.is_none() {
                        self.thought_seq = Some(shell.next_seq(sid).await);
                    }
                    let seq = self.thought_seq.unwrap_or(1);
                    let line = if delta.contains('\n') {
                        delta.trim_end_matches('\n').to_string()
                    } else {
                        delta
                    };
                    if !line.is_empty() {
                        bus.publish_stream_delta(sid, &self.thought_mid, &line, seq, "thought")
                            .await;
                    }
                }
            }
            PlatformEvent::ToolCallBegin {
                call_id,
                name,
                input_json,
            } => {
                self.flush_thought(shell, bus, sid).await;
                if !self.open_tools.iter().any(|n| n == &name) {
                    self.open_tools.push(name.clone());
                }
                if let Some(bus) = bus {
                    let st = status_tools(&self.open_tools);
                    self.publish_status(Some(bus), sid, &st).await;
                    let seq = shell.next_seq(sid).await;
                    bus.publish_record_complete(
                        sid,
                        "tool_call",
                        &call_id,
                        &input_json,
                        seq,
                        &name,
                        &call_id,
                        false,
                        Some(&self.explore_block),
                        Some(true),
                    )
                    .await;
                }
                shell
                    .append_transcript(
                        sid,
                        serde_json::json!({
                            "id": call_id,
                            "role": "tool_call",
                            "content": input_json,
                            "tool_name": name,
                            "tool_call_id": call_id,
                            "ts": chrono::Utc::now().to_rfc3339(),
                        }),
                    )
                    .await;
            }
            PlatformEvent::ToolCallEnd {
                call_id,
                output_json,
            } => {
                let result_id = format!("{call_id}:result");
                if let Some(bus) = bus {
                    let seq = shell.next_seq(sid).await;
                    bus.publish_record_complete(
                        sid,
                        "tool_result",
                        &result_id,
                        &output_json,
                        seq,
                        "",
                        &call_id,
                        false,
                        Some(&self.explore_block),
                        Some(true),
                    )
                    .await;
                }
                shell
                    .append_transcript(
                        sid,
                        serde_json::json!({
                            "id": result_id,
                            "role": "tool_result",
                            "content": output_json,
                            "tool_call_id": call_id,
                            "ts": chrono::Utc::now().to_rfc3339(),
                        }),
                    )
                    .await;
            }
            PlatformEvent::TextDelta { text: delta } => {
                self.flush_thought(shell, bus, sid).await;
                self.open_tools.clear();
                self.text.push_str(&delta);
                if let Some(bus) = bus {
                    let st = status_streaming(&self.assistant_mid);
                    self.publish_status(Some(bus), sid, &st).await;
                    if self.stream_seq.is_none() {
                        self.stream_seq = Some(shell.next_seq(sid).await);
                    }
                    let seq = self.stream_seq.unwrap_or(1);
                    let line = if delta.contains('\n') {
                        delta.trim_end_matches('\n').to_string()
                    } else {
                        delta
                    };
                    if !line.is_empty() {
                        bus.publish_stream_delta(sid, &self.assistant_mid, &line, seq, "assistant")
                            .await;
                    }
                }
            }
            PlatformEvent::TurnError { message } => {
                self.ended_error = true;
                self.flush_thought(shell, bus, sid).await;
                if let Some(bus) = bus {
                    bus.publish_error(sid, &self.assistant_mid, &message).await;
                    self.publish_status(Some(bus), sid, r#"{"status":"idle"}"#)
                        .await;
                }
            }
            PlatformEvent::TurnEnd => {
                self.flush_thought(shell, bus, sid).await;
            }
            PlatformEvent::Usage {
                input_tokens,
                output_tokens,
                context_used,
                context_size,
                cache_read_tokens,
                cache_write_tokens,
            } => {
                self.apply_usage(
                    shell,
                    bus,
                    sid,
                    input_tokens,
                    output_tokens,
                    context_used,
                    context_size,
                    cache_read_tokens,
                    cache_write_tokens,
                )
                .await;
            }
            PlatformEvent::PermissionRequest { request_id, .. } => {
                // ACP `session/request_permission` is answered by PermissionGate
                // (MQTT tool_approval_needed → POST /approval). Projection is
                // informational only — do not double-publish.
                tracing::debug!(
                    %request_id,
                    session_id = %sid,
                    "external permission_request (awaiting Host approval)"
                );
            }
            PlatformEvent::SessionNotice { code, message } => {
                let mid = uuid::Uuid::new_v4().to_string();
                shell
                    .append_transcript(
                        sid,
                        serde_json::json!({
                            "id": mid,
                            "role": "system",
                            "content": message,
                            "metadata": { "type": "session_notice", "code": code },
                            "ts": chrono::Utc::now().to_rfc3339(),
                        }),
                    )
                    .await;
                if let Some(bus) = bus {
                    let seq = shell.next_seq(sid).await;
                    bus.publish_record_complete(
                        sid,
                        "system",
                        &mid,
                        &message,
                        seq,
                        "",
                        "",
                        false,
                        None,
                        Some(false),
                    )
                    .await;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_usage(
        &mut self,
        shell: &SessionShell,
        bus: Option<&SessionEventBus>,
        sid: &str,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
        context_used: Option<u64>,
        context_size: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
    ) {
        if let Some(size) = context_size.filter(|s| *s > 0) {
            self.context_window = size;
        }
        // Prefer explicit input/output; fall back to context `used` for the ring.
        let prompt = input_tokens.or(context_used).unwrap_or(0);
        let completion = output_tokens.unwrap_or(0);
        let cache_read = cache_read_tokens.unwrap_or(0);
        let cache_write = cache_write_tokens.unwrap_or(0);

        // Fold billed tokens when the vendor reported a real call (non-zero prompt
        // OR non-zero completion). Pure context-window updates (used/size only)
        // still refresh the gauge without double-counting totals.
        let is_call = input_tokens.is_some() || output_tokens.is_some();
        if is_call && (prompt > 0 || completion > 0) {
            let call = UsageInfo {
                prompt_tokens: prompt,
                completion_tokens: completion,
                total_tokens: prompt.saturating_add(completion),
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                reasoning_tokens: 0,
            };
            self.session_tokens = self.session_tokens.folded_with_call(&call);
            {
                let mut agent = shell.agent_tokens.lock().await;
                *agent = agent.folded_with_call(&call);
            }
        } else if let Some(used) = context_used {
            // Context-fill only: update last_input for the ring, keep totals.
            self.session_tokens.last_input = used;
        }

        let meta_override = shell
            .meta
            .get(sid)
            .ok()
            .flatten()
            .and_then(|m| m.context_window);
        let window = effective_context_window(meta_override, self.context_window);
        let display_input = if let Some(used) = context_used {
            used
        } else {
            self.session_tokens.last_input
        };
        let display_output = self.session_tokens.last_output;
        let usage_percent = if window > 0 {
            ((display_input as f64 / window as f64) * 100.0).clamp(0.0, 100.0) as u8
        } else {
            0
        };
        let agent = shell.agent_tokens.lock().await.clone();
        let ctx = ContextUsageInfo {
            context_window: window,
            input_tokens: display_input,
            output_tokens: display_output,
            total_tokens: display_input.saturating_add(display_output),
            max_input_tokens: None,
            usable_context: window.saturating_sub(display_input),
            usage_percent,
            total_input_tokens: Some(self.session_tokens.total_input),
            total_output_tokens: Some(self.session_tokens.total_output),
            agent_total_input_tokens: Some(agent.total_input),
            agent_total_output_tokens: Some(agent.total_output),
            cache_read_tokens: if self.session_tokens.last_cache_read > 0 {
                Some(self.session_tokens.last_cache_read)
            } else {
                None
            },
            cache_write_tokens: if self.session_tokens.last_cache_write > 0 {
                Some(self.session_tokens.last_cache_write)
            } else {
                None
            },
            total_cache_read_tokens: Some(self.session_tokens.total_cache_read),
            total_cache_write_tokens: Some(self.session_tokens.total_cache_write),
            agent_total_cache_read_tokens: Some(agent.total_cache_read),
            agent_total_cache_write_tokens: Some(agent.total_cache_write),
            sections: None,
            iteration: None,
            avg_tps: None,
            avg_ttft_ms: None,
        };
        self.last_usage = Some(ctx.clone());

        if let Some(mut meta) = shell.meta.get(sid).ok().flatten() {
            meta.tokens = Some(self.session_tokens.clone());
            let _ = shell.meta.upsert(&meta);
        }

        if let Some(bus) = bus {
            bus.publish_context_usage(sid, &ctx).await;
            bus.publish_session_state_with_usage(
                sid,
                &self.status_json,
                self.message_count,
                Some(&ctx),
            )
            .await;
        }
    }

    async fn publish_status(
        &mut self,
        bus: Option<&SessionEventBus>,
        sid: &str,
        status_json: &str,
    ) {
        self.status_json = status_json.to_string();
        if let Some(bus) = bus {
            bus.publish_session_state_with_usage(
                sid,
                status_json,
                self.message_count,
                self.last_usage.as_ref(),
            )
            .await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_vendor_turn(
    shell: Arc<SessionShell>,
    lanes: Arc<SessionLaneTable>,
    bus: Option<Arc<SessionEventBus>>,
    profile_id: String,
    workspace: TurnWorkspace,
    sid: String,
    content: String,
    prior_count: u64,
) -> anyhow::Result<()> {
    shell.turns_in_flight.fetch_add(1, Ordering::SeqCst);
    struct TurnFlight<'a>(&'a AtomicUsize);
    impl Drop for TurnFlight<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    let _turn_guard = TurnFlight(&shell.turns_in_flight);

    let session_tokens = shell
        .meta
        .get(&sid)
        .ok()
        .flatten()
        .and_then(|m| m.tokens)
        .unwrap_or_default();

    let live = Arc::new(Mutex::new(LiveTurnProj {
        text: String::new(),
        thought: String::new(),
        thought_open: false,
        stream_seq: None,
        thought_seq: None,
        open_tools: Vec::new(),
        explore_block: uuid::Uuid::new_v4().to_string(),
        assistant_mid: uuid::Uuid::new_v4().to_string(),
        thought_mid: uuid::Uuid::new_v4().to_string(),
        ended_error: false,
        message_count: prior_count + 1,
        session_tokens,
        context_window: 0,
        last_usage: None,
        status_json: r#"{"status":"llm_awaiting_first_chunk"}"#.into(),
    }));

    let outcome = {
        let shell_c = shell.clone();
        let bus_c = bus.clone();
        let sid_c = sid.clone();
        let live_c = live.clone();
        // Host session lane: reuse ACP session across turns (no dispose here).
        lanes
            .run_turn_streaming(
                &sid,
                TurnRequest {
                    profile_id,
                    workspace: workspace.path,
                    message: content,
                    // Host RW ≠ DSH Full Access. Escalations go through
                    // `session/request_permission` → Host approval UI.
                    full_access: false,
                    workspace_access: workspace.access,
                    model: None,
                },
                move |ev| {
                    let shell = shell_c.clone();
                    let bus = bus_c.clone();
                    let sid = sid_c.clone();
                    let live = live_c.clone();
                    async move {
                        let mut proj = live.lock().await;
                        proj.on_event(&shell, bus.as_deref(), &sid, ev).await;
                    }
                },
            )
            .await
    };

    let proj = live.lock().await;
    if proj.ended_error {
        return Ok(());
    }

    match outcome {
        Ok(turn) => {
            let text = proj.text.clone();
            let assistant_mid = proj.assistant_mid.clone();
            shell
                .append_transcript(
                    &sid,
                    serde_json::json!({
                        "id": assistant_mid,
                        "role": "assistant",
                        "content": text,
                        "ts": chrono::Utc::now().to_rfc3339(),
                    }),
                )
                .await;

            let mut published_model: Option<String> = None;
            if let Some(mut meta) = shell.meta.get(&sid).ok().flatten() {
                meta.message_count = prior_count + 2;
                meta.last_active_at = chrono::Utc::now().to_rfc3339();
                // Vendor model is Status read-only (set unsupported for external).
                if let Some(model) = turn.vendor_model.clone()
                    && meta.model.as_deref() != Some(model.as_str())
                {
                    meta.model = Some(model.clone());
                    published_model = Some(model);
                }
                let _ = shell.meta.upsert(&meta);
            }

            if let Some(bus) = &bus {
                let seq = shell.next_seq(&sid).await;
                bus.publish_record_complete(
                    &sid,
                    "assistant",
                    &assistant_mid,
                    &text,
                    seq,
                    "",
                    "",
                    false,
                    Some(&assistant_mid),
                    Some(false),
                )
                .await;
                bus.publish_done(&sid, &assistant_mid).await;
                bus.publish_session_state_with_usage(
                    &sid,
                    r#"{"status":"idle"}"#,
                    prior_count + 2,
                    proj.last_usage.as_ref(),
                )
                .await;
                if let Some(model) = published_model {
                    let ws = shell
                        .meta
                        .get(&sid)
                        .ok()
                        .flatten()
                        .and_then(|m| m.workspace_id.clone())
                        .unwrap_or_else(|| "__agent_home__".into());
                    let title = shell
                        .meta
                        .get(&sid)
                        .ok()
                        .flatten()
                        .and_then(|m| m.title.clone());
                    bus.publish_session_config(
                        &sid,
                        &ws,
                        title.as_deref(),
                        Some(&model),
                        None,
                        None,
                    )
                    .await;
                }
            }
        }
        Err(err) => {
            if let Some(bus) = &bus {
                bus.publish_error(&sid, &proj.assistant_mid, &err.to_string())
                    .await;
                bus.publish_session_state_with_usage(
                    &sid,
                    r#"{"status":"idle"}"#,
                    prior_count + 1,
                    proj.last_usage.as_ref(),
                )
                .await;
            }
        }
    }
    Ok(())
}

async fn stop_turn(
    State(state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
) -> impl IntoResponse {
    let _ = state.lanes.cancel(&sid).await;
    if let Some(bus) = &state.bus {
        let count = state
            .shell
            .meta
            .get(&sid)
            .ok()
            .flatten()
            .map(|m| m.message_count)
            .unwrap_or(0);
        bus.publish_session_state(&sid, r#"{"status":"idle"}"#, count)
            .await;
    }
    StatusCode::ACCEPTED.into_response()
}

#[derive(Deserialize)]
struct ApprovalBody {
    request_id: String,
    approved: bool,
    #[serde(default)]
    allow_all_session: bool,
    #[serde(default)]
    reason: Option<String>,
}

/// Desktop `sendApproval` → unblock ACP `session/request_permission`.
async fn post_approval(
    State(_state): State<SessionHttpState>,
    AxumPath(sid): AxumPath<String>,
    body: Option<Json<ApprovalBody>>,
) -> impl IntoResponse {
    let Some(Json(body)) = body else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "missing_body" })),
        )
            .into_response();
    };
    let _ = (&sid, body.allow_all_session, body.reason);
    if body.allow_all_session {
        // Treat as Full Access for the remainder of the live turn.
        permission_gate().begin_turn(&sid, true);
    }
    if permission_gate().resolve(&body.request_id, body.approved) {
        StatusCode::ACCEPTED.into_response()
    } else {
        // Stale / already timed out — still 202 so Desktop clears the card.
        tracing::debug!(
            request_id = %body.request_id,
            session_id = %sid,
            "approval for unknown/expired request_id"
        );
        StatusCode::ACCEPTED.into_response()
    }
}

async fn latest_session(State(state): State<SessionHttpState>) -> impl IntoResponse {
    let all = state.shell.meta.list_recent(1).unwrap_or_default();
    if let Some(m) = all.first() {
        Json(serde_json::json!({
            "session_id": m.session_id,
            "title": m.title,
        }))
        .into_response()
    } else {
        // Match builtin ADR-085 D4: empty → 404 `no_session`, not 204.
        // Desktop `fetchLatestSession` does `resp.json()` on 2xx; a 204 body
        // throws "Unexpected end of JSON input" → `unavailable` → ChatPanel
        // hangs on "Loading session…" forever (never falls through to create).
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "no_session" })),
        )
            .into_response()
    }
}

/// Session-sourced model list (W2.1). Empty until a lane is open / vendor reported.
/// Picker remains gated by `show_model_picker && model_list` on Desktop.
async fn list_models(State(state): State<SessionHttpState>) -> impl IntoResponse {
    let models = state.lanes.available_models_any().await;
    let models_json: Vec<serde_json::Value> = models
        .into_iter()
        .map(|id| {
            serde_json::json!({
                "id": id,
                "name": id,
            })
        })
        .collect();
    Json(serde_json::json!({
        "models": models_json,
        "providers": []
    }))
}

async fn empty_usage(AxumPath(_sid): AxumPath<String>) -> impl IntoResponse {
    Json(serde_json::json!({ "usage": null }))
}

/// First-message title heuristic — mirrors Desktop `deriveSessionTitle`.
fn derive_session_title(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = collapsed.chars().collect();
    const MAX: usize = 24;
    if chars.len() > MAX {
        format!("{}…", chars[..MAX].iter().collect::<String>())
    } else {
        chars.into_iter().collect()
    }
}

fn read_transcript_jsonl(path: &Path) -> Vec<serde_json::Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn append_transcript_jsonl_line(path: &Path, entry: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    if let Ok(line) = serde_json::to_string(entry) {
        let _ = writeln!(file, "{line}");
    }
}

#[allow(dead_code)]
fn ensure_work_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}
