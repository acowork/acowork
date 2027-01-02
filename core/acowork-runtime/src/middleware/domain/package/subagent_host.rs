//! ADR-135 P2: in-process subagent host manager.
//!
//! Each named specialist gets a lazy [`SubagentHost`] with its own
//! [`AgentCore`] + [`SessionManager`]. Parent provider / vault shares are
//! installed after Phase B; dispatch is synchronous (tool waits for idle).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use acowork_core::permission::Permission;
use acowork_core::providers::traits::Provider;
use acowork_core::SubagentsConfig;
use serde_json::Value;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::agent::intent_turn::{render_intent_message, TurnSurface};
use crate::middleware::domain::agent::loop_::{ChunkEvent, CompressionAction, SessionChunkEvent};
use crate::middleware::domain::agent::session::session_manager::{
    RoutedIntent, SessionManager, SessionManagerConfig,
};
use crate::middleware::domain::agent::session::session_task::SessionMessage;
use crate::middleware::domain::agent::session_state::SessionStatus;
use crate::middleware::domain::cancellation::{CancelHandle, CancellationReason, StopSource};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use crate::middleware::domain::conversation::read::read_messages_paginated;
use crate::middleware::domain::package::loader::load_manifest;
use crate::middleware::domain::package::prompt_builder::build_system_prompt;
use crate::middleware::domain::package::subagents::{
    chat_exec_empty_outcome_text, normalize_subagent_name, AgentRole, PreparedSubagents,
    SubagentEntry, SubagentLoadError, SubagentOrigin, CHAT_EXEC_GONE_TEXT,
    CHAT_EXEC_RELAY_FAIL_TEXT, CHAT_SUBAGENT_NAME,
};
use crate::middleware::domain::tools::builtin;
use crate::middleware::domain::tools::builtin::intent_send::IntentSendConfig;
use crate::middleware::domain::tools::registry::ToolRegistry;
use crate::middleware::domain::tools::workspace_resolver::WorkspaceResolver;
use crate::model::config::RuntimeConfig;

/// Soft ceiling for one in-process subagent turn (ADR-135 sync wait).
pub const SUBAGENT_TURN_TIMEOUT: Duration = Duration::from_secs(600);

/// Shared parent resources installed after Phase B constructs the primary core.
#[derive(Clone)]
pub struct ParentShares {
    pub provider: Arc<dyn Provider>,
    /// Primary [`AgentCore`] — child hosts adopt its provider plane
    /// (vault / list / fallback / compat / health) by Arc share.
    /// `None` only in unit tests that drive a MockProvider without a parent SM.
    pub parent_core: Option<Arc<AgentCore>>,
    pub parent_config: RuntimeConfig,
    pub parent_permissions: Vec<Permission>,
    pub parent_instance_id: String,
    pub parent_work_dir: PathBuf,
    /// Late-bound parent [`SessionManager`] slot — used to look up the
    /// calling session's [`CancelHandle`] for D14 cascade.
    pub parent_sessions: crate::adapter::http::server::SharedSessionManagerSlot,
    /// Parent MQTT chunk plane (ADR-135 D12 U4). Child card events are
    /// rewritten onto the parent exec `session_id` and sent here.
    pub parent_chunk_tx: Option<mpsc::Sender<SessionChunkEvent>>,
    /// Parent project workspaces (`agent_workspaces.json`). Shared so chat
    /// (and workers) inject the same `## Workspace Environment` / AGENTS.md
    /// and resolve `file_read` / `glob_search` against the bot's configured
    /// dirs. `None` only in unit tests that do not exercise workspace injection.
    pub parent_resolver: Option<Arc<std::sync::RwLock<WorkspaceResolver>>>,
    /// Formatted user identity block (`## User` language/timezone). Seeded
    /// into child `SessionManagerConfig`; live profile pushes also update
    /// hosts via [`SubagentHostManager::update_user_identity`].
    pub identity_context: Option<String>,
    /// Parent process `SharedSessionSnapshots` — child hosts register their
    /// session Arcs here so `GET /sessions/{sid}` can return persisted
    /// `context_usage` (same cold-load path execute sessions use). `None`
    /// only in unit tests that do not exercise HTTP session state.
    pub session_snapshots:
        Option<crate::middleware::domain::agent::session_state::SharedSessionSnapshots>,
    /// Parent process `SharedSessionConfigs` — child hosts register their
    /// session Arcs here too, so a chat/worker host is resident-reachable for
    /// `GET/PUT /sessions/{sid}/config` and for `usage_recompute` (which reads
    /// the conversation out of this map and bails out early without it).
    /// `None` only in unit tests that do not exercise HTTP session config.
    pub session_configs: Option<crate::middleware::domain::SharedSessionConfigs>,
}

/// One projected interactive card awaiting a parent-surface answer (D12 U4).
struct PendingCard {
    subagent_name: String,
    child_session_id: String,
    /// Child host session table — deliver without locking [`SubagentHostManager`].
    sessions: Arc<Mutex<SessionManager>>,
}

/// ADR-135 D12 U4: project child approval / ask-question cards onto the
/// parent exec MQTT plane, and route parent HTTP answers back into the
/// child host's inbound channel.
///
/// Lives behind its own `Arc` (also mirrored on `HttpState`) so approval
/// write-back never needs the host-manager mutex held across a sync turn.
pub struct SubagentCardRouter {
    /// Std mutex: set once at Phase B install; read on every child card.
    parent_chunk_tx: std::sync::Mutex<Option<mpsc::Sender<SessionChunkEvent>>>,
    /// child_session_id → (parent_session_id, subagent_name)
    projections: Mutex<HashMap<String, (String, String)>>,
    /// request_id → child route
    pending: Mutex<HashMap<String, PendingCard>>,
}

impl SubagentCardRouter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            parent_chunk_tx: std::sync::Mutex::new(None),
            projections: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        })
    }

    fn set_parent_chunk_tx(&self, tx: Option<mpsc::Sender<SessionChunkEvent>>) {
        *self
            .parent_chunk_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = tx;
    }

    async fn bind_projection(&self, child_sid: &str, parent_sid: &str, name: &str) {
        self.projections.lock().await.insert(
            child_sid.to_string(),
            (parent_sid.to_string(), name.to_string()),
        );
    }

    async fn unbind_projection(&self, child_sid: &str) {
        self.projections.lock().await.remove(child_sid);
        self.pending
            .lock()
            .await
            .retain(|_, p| p.child_session_id != child_sid);
    }

    async fn project_child_event(
        &self,
        evt: SessionChunkEvent,
        sessions: &Arc<Mutex<SessionManager>>,
    ) {
        let parent_tx = self
            .parent_chunk_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(tx) = parent_tx else {
            return;
        };
        let child_sid = evt.session_id.clone();

        // Live telemetry (status + context window) always republishes under the
        // CHILD session id on the parent MQTT plane. Chat-host turns never bind
        // a U4 projection (`parent_session_id` is None), so the projection gate
        // below used to drop every SessionStateChanged / ContextUsage for them
        // — Desktop then had no phase word and fell back to "working on it".
        // Keep the child sid (do NOT rewrite onto a parent exec session): the
        // chat / worker session is its own node in the four-layer stack.
        match evt.event {
            event @ (ChunkEvent::SessionStateChanged { .. } | ChunkEvent::ContextUsage(_)) => {
                if tx
                    .send(SessionChunkEvent {
                        session_id: child_sid.clone(),
                        event,
                    })
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        child_session = %child_sid,
                        "ADR-135: parent chunk channel closed — child telemetry not forwarded"
                    );
                }
            }
            // Chat→execute delegation cards are read from the CHAT HOST's own
            // transcript, and a chat-host turn binds no U4 projection — so the
            // gate below dropped its records and Desktop never learned the host
            // log had grown. The cards then appeared only when the surface
            // remounted. Forward them under the CHILD sid, exactly like the
            // telemetry arm above: the Desktop uses the arriving row as the
            // signal to re-read the host transcript.
            //
            // A projected child (worker session) keeps the old behaviour — its
            // rows belong to the parent execution session's own stream, and
            // republishing them there would double-write its transcript.
            event @ ChunkEvent::RecordComplete { .. } => {
                if self.projections.lock().await.contains_key(&child_sid) {
                    return;
                }
                if tx
                    .send(SessionChunkEvent {
                        session_id: child_sid.clone(),
                        event,
                    })
                    .await
                    .is_err()
                {
                    tracing::warn!(
                        child_session = %child_sid,
                        "ADR-135: parent chunk channel closed — child record not forwarded"
                    );
                }
            }
            event => {
                let (parent_sid, subagent_name) = {
                    let map = self.projections.lock().await;
                    match map.get(&child_sid) {
                        Some((p, n)) => (p.clone(), n.clone()),
                        None => return,
                    }
                };
                match event {
                    event @ (ChunkEvent::ToolApprovalNeeded { .. }
                    | ChunkEvent::AskQuestion { .. }) => {
                        let request_id = match &event {
                            ChunkEvent::ToolApprovalNeeded { request_id, .. }
                            | ChunkEvent::AskQuestion { request_id, .. } => request_id.clone(),
                            _ => unreachable!(),
                        };
                        // Register only after the parent plane accepts the event —
                        // a dropped card must not leave a write-back slot with no UI.
                        if tx
                            .send(SessionChunkEvent {
                                session_id: parent_sid,
                                event,
                            })
                            .await
                            .is_err()
                        {
                            tracing::warn!(
                                child_session = %child_sid,
                                subagent = %subagent_name,
                                "ADR-135 U4: parent chunk channel closed — card not projected"
                            );
                            return;
                        }
                        self.pending.lock().await.insert(
                            request_id,
                            PendingCard {
                                subagent_name,
                                child_session_id: child_sid,
                                sessions: Arc::clone(sessions),
                            },
                        );
                    }
                    ChunkEvent::ClearRetainedEvent { event_type }
                        if event_type == "tool_approval_needed" || event_type == "ask_question" =>
                    {
                        // Drop write-back slots for this child — the UI card is gone.
                        self.pending
                            .lock()
                            .await
                            .retain(|_, p| p.child_session_id != child_sid);
                        if tx
                            .send(SessionChunkEvent {
                                session_id: parent_sid,
                                event: ChunkEvent::ClearRetainedEvent { event_type },
                            })
                            .await
                            .is_err()
                        {
                            tracing::warn!(
                                child_session = %child_sid,
                                "ADR-135 U4: parent chunk channel closed — clear not projected"
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Deliver a parent-facing card answer into the child host.
    /// Returns `true` when `request_id` was a projected subagent card.
    pub async fn deliver_projected_answer(
        &self,
        request_id: &str,
        mut msg: InboundMessage,
    ) -> bool {
        let Some(card) = self.pending.lock().await.remove(request_id) else {
            return false;
        };
        match &mut msg {
            InboundMessage::ApprovalDecision { session_id, .. }
            | InboundMessage::QuestionAnswer { session_id, .. } => {
                *session_id = card.child_session_id.clone();
            }
            _ => {}
        }
        let sm = card.sessions.lock().await;
        let Some(handle) = sm.get_session(&card.child_session_id) else {
            tracing::warn!(
                request_id,
                child_session = %card.child_session_id,
                "ADR-135 U4: projected card answer but child session is gone"
            );
            return true;
        };
        if let Err(e) = handle.send_inbound(msg) {
            tracing::warn!(
                request_id,
                child_session = %card.child_session_id,
                error = ?e,
                "ADR-135 U4: failed to deliver projected card answer to child"
            );
        } else {
            tracing::info!(
                request_id,
                subagent = %card.subagent_name,
                child_session = %card.child_session_id,
                "ADR-135 U4: projected card answer delivered to child host"
            );
        }
        true
    }
}

/// ADR-135 D8 / D12 U7: terminal of one child turn, taken from the agent-loop
/// chunk plane (`Done` / `Error` / `Stopped`) — **not** a post-hoc JSONL scrape.
///
/// SessionTask already emits `ChunkEvent::Done { content }` with the
/// `agent_loop.run()` return value after the turn persists. Scraping the
/// conversation file races flush and can yield an empty tool result while the
/// envelope still claims "replied" — which violates U7 ("must not end as
/// delivery confirmed only").
#[derive(Debug, Clone)]
enum TurnTerminal {
    Done { content: String },
    Error { user_message: String, detail: String },
    Stopped { content: String },
}

/// Per child `session_id` oneshot waiters registered for the in-flight
/// `intent_send(subagent:…)` dispatch. The host chunk bridge observes
/// terminal events and completes the matching waiter.
///
/// **Only `Done` / `Stopped` complete the waiter immediately.** Mid-turn
/// `ChunkEvent::Error` is also used for non-fatal diagnostics (e.g. missing
/// model capabilities for context-usage display) — those must not steal the
/// Done channel. Hard failures still surface: SessionTask emits Error and
/// leaves the session Idle without Done; the wait Idle path then takes the
/// stashed Error.
struct TurnTerminalHub {
    waiters: Mutex<HashMap<String, tokio::sync::oneshot::Sender<TurnTerminal>>>,
    /// Last Error seen for a session while a waiter is registered.
    pending_errors: Mutex<HashMap<String, TurnTerminal>>,
}

impl TurnTerminalHub {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            waiters: Mutex::new(HashMap::new()),
            pending_errors: Mutex::new(HashMap::new()),
        })
    }

    async fn register(
        &self,
        session_id: &str,
        tx: tokio::sync::oneshot::Sender<TurnTerminal>,
    ) {
        self.pending_errors.lock().await.remove(session_id);
        self.waiters
            .lock()
            .await
            .insert(session_id.to_string(), tx);
    }

    async fn cancel(&self, session_id: &str) {
        self.waiters.lock().await.remove(session_id);
        self.pending_errors.lock().await.remove(session_id);
    }

    async fn take_pending_error(&self, session_id: &str) -> Option<TurnTerminal> {
        self.pending_errors.lock().await.remove(session_id)
    }

    async fn observe(&self, evt: &SessionChunkEvent) {
        match &evt.event {
            ChunkEvent::Done { content, .. } => {
                self.pending_errors.lock().await.remove(&evt.session_id);
                self.complete(
                    &evt.session_id,
                    TurnTerminal::Done {
                        content: content.clone(),
                    },
                )
                .await;
            }
            ChunkEvent::Stopped { content } => {
                self.pending_errors.lock().await.remove(&evt.session_id);
                self.complete(
                    &evt.session_id,
                    TurnTerminal::Stopped {
                        content: content.clone(),
                    },
                )
                .await;
            }
            ChunkEvent::Error {
                user_message,
                detail,
                ..
            } => {
                // Stash only — Completing here would drop Done from a turn
                // that still succeeds after a mid-loop diagnostic Error.
                let has_waiter = self.waiters.lock().await.contains_key(&evt.session_id);
                if has_waiter {
                    self.pending_errors.lock().await.insert(
                        evt.session_id.clone(),
                        TurnTerminal::Error {
                            user_message: user_message.clone(),
                            detail: detail.clone(),
                        },
                    );
                }
            }
            _ => {}
        }
    }

    async fn complete(&self, session_id: &str, terminal: TurnTerminal) {
        let tx = self.waiters.lock().await.remove(session_id);
        if let Some(tx) = tx {
            let _ = tx.send(terminal);
        }
    }
}

/// One live in-process specialist.
pub struct SubagentHost {
    pub name: String,
    pub work_dir: PathBuf,
    pub core: Arc<AgentCore>,
    pub sessions: Arc<Mutex<SessionManager>>,
    pub last_turn_ended: Instant,
    /// Abort the D12 U4 chunk bridge when the host is reclaimed.
    bridge_abort: Option<AbortHandle>,
}

/// ADR-135 D15/D18: what Setup Prompts & Skills needs to know about one target.
#[derive(Debug)]
pub struct SetupPromptTarget {
    /// Definition root (instance seed or package `subagents/<name>/`).
    pub package_dir: PathBuf,
    /// chat / worker — decides whether a framework default exists at all.
    pub role: AgentRole,
    /// Which layer the definition came from. A **package** definition is the
    /// package's own prompt file: Setup may read it but a framework Reset
    /// would overwrite deliverable bytes (ADR-124), so Reset is refused.
    pub origin: SubagentOrigin,
}

/// Why a Setup-targeted lookup failed — typed, so the HTTP adapter maps a
/// status code instead of guessing from English prose (ADR-133: the adapter
/// translates, it does not interpret domain wording).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupTargetError {
    /// The name does not match the `[a-z0-9_-]{1,32}` contract → 400.
    InvalidName(String),
    /// No definition with that name in either layer → 404.
    Unknown(String),
    /// Filesystem / manifest failure → 500.
    Io(String),
}

impl SetupTargetError {
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidName(m) | Self::Unknown(m) | Self::Io(m) => m,
        }
    }
}

impl std::fmt::Display for SetupTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Registry + lazy host map for in-package subagents.
pub struct SubagentHostManager {
    registry: HashMap<String, SubagentEntry>,
    /// Boot-scan load failures retained for `GET /agents/{id}/subagents` (P3).
    load_errors: Vec<SubagentLoadError>,
    hosts: HashMap<String, SubagentHost>,
    cfg: SubagentsConfig,
    shares: Option<ParentShares>,
    /// ADR-135 D13 R3 / D12 U6: open secondary-capsule refcounts per host
    /// name. Closing a capsule (P3) decrements only — it never kills the host.
    capsule_refs: HashMap<String, u32>,
    /// ADR-135 D12 U4 card projection + write-back router.
    card_router: Arc<SubagentCardRouter>,
    /// ADR-135 D8: Done/Error/Stopped → in-process tool result body.
    terminal_hub: Arc<TurnTerminalHub>,
    /// ADR-135 D20 R4: per chat-host session, where this turn projects into
    /// the user-service chat log. Shared with the chat host's `intent_send`
    /// tool (which reads it without the manager lock). Not an execute-session
    /// router — continuation is the LLM's `conversation_id`.
    chat_coords: Arc<
        tokio::sync::RwLock<
            HashMap<String, crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection>,
        >,
    >,
    /// Self-reference for the chat host's `intent_send` return trip (§9.10 R2
    /// #5). `Weak` on purpose — a strong one would be a cycle.
    self_weak: Option<std::sync::Weak<Mutex<SubagentHostManager>>>,
    /// ADR-138 §7.3: one serial gate per chat conversation, so two turns of
    /// the same chat session never overlap. `TurnTerminalHub` holds exactly one
    /// waiter per child session, so an overlap did not interleave the turns —
    /// it made the first one lose its terminal event and fall back to a
    /// fingerprint/Idle guess. See [`chat_turn_gate`] for how it is taken.
    ///
    /// ponytail: the map keeps one entry per chat conversation this process
    /// has ever served; entries whose gate nobody holds are swept on the next
    /// lookup (`Arc::strong_count == 1`), so it is bounded by the chats with a
    /// turn in flight rather than by traffic.
    chat_gates: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

/// What a child-host turn delivers: a capability dispatch, or a human's chat
/// words on the chat agent's session (ADR-135 D22).
enum TurnBody {
    Intent { action: String, params: Value },
    /// `attached_items` is the human's own list (ADR-046): images and
    /// workspace references the composer stamped on the turn. Dropping it here
    /// would send the chat agent a message with no attachment while the group
    /// still shows the picture.
    Chat {
        content: String,
        attached_items: Option<Vec<acowork_core::protocol::AttachedItem>>,
        /// ADR-135 D23: the Chat log this conversation answers in. The chat
        /// host's session is BOUND to it — that binding is the context
        /// `chat_history_read` reads the group through, and it is deliberately
        /// not an obligation to write there (`TurnSurface::in_chat`).
        chat_log: String,
        /// ADR-135 D22 §9.8 #20: group-log message id (human row). Gateway
        /// redelivery of the same id must not open a second inbound row.
        inbound_message_id: String,
        /// ADR-138 §7.2: the 多 Bot 协作 topic this turn answers in. The chat
        /// host session is one per (agent, group), so the topic rides the turn
        /// — `chat_history_read` filters the group log by it.
        panel_root: Option<String>,
    },
}

/// Inputs for one synchronous in-process dispatch.
pub struct SubagentDispatchRequest {
    pub name: String,
    pub action: String,
    pub params: Value,
    pub conversation_id: Option<String>,
    pub parent_session_id: Option<String>,
}

/// Successful in-process reply payload.
#[derive(Debug)]
pub struct SubagentDispatchOk {
    pub content: String,
    pub session_id: String,
    pub conversation_id: String,
}

/// Why a human chat turn did not start. `AlreadySeen` is control flow, not a
/// fault: Gateway redelivered a human row the chat session already has
/// (ADR-135 D22 §9.8 #20), so the caller must stay silent instead of writing
/// a failure answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatTurnError {
    AlreadySeen,
    Failed(String),
}

impl std::fmt::Display for ChatTurnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadySeen => f.write_str("already_seen"),
            Self::Failed(e) => f.write_str(e),
        }
    }
}

/// In-flight child turn — wait **outside** the host-manager mutex (D12 U4).
pub struct SubagentTurnWait {
    name: String,
    sessions: Arc<Mutex<SessionManager>>,
    /// ADR-135 §9.10 R2 #3: the dispatch layer reads it to ask whether this
    /// chat turn delegated (a receipt row is owed only when it did).
    pub session_id: String,
    conversation_id: String,
    /// Assistant-message fingerprint before deliver — detects completion when
    /// status never appears Active (mock / coalesced watch).
    baseline_assistant_fp: (usize, String),
    status_rx: tokio::sync::watch::Receiver<SessionStatus>,
    child_cancel: Option<CancelHandle>,
    parent_cancel: Option<CancelHandle>,
    card_router: Arc<SubagentCardRouter>,
    /// Filled by the host chunk bridge when SessionTask emits Done/Error/Stopped.
    terminal_rx: Option<tokio::sync::oneshot::Receiver<TurnTerminal>>,
    terminal_hub: Arc<TurnTerminalHub>,
}

/// Low-level status wait (tests / progress probe). Prefer
/// [`SubagentTurnResult`] for the in-process tool contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Idle,
    ParentInterrupted,
    Timeout,
}

/// ADR-135 D8/U7: result of waiting for a child turn — always a terminal
/// reply body, an explicit failure, or interrupt/timeout. Never "delivery
/// confirmed with empty scrape".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentTurnResult {
    Replied { content: String },
    Failed { reason: String },
    ParentInterrupted,
    Timeout,
}

/// ADR-138 §7.3: wait for this chat conversation's turn slot.
///
/// Taken **outside** the host-manager lock and held for the whole turn —
/// dropped right after `finish_dispatch` — so at most one turn per chat
/// session is in flight. `TurnTerminalHub` keeps one waiter per child session,
/// so an overlap did not interleave the two turns; it silently stole the first
/// turn's terminal event. This also closes the older "two people @ the same
/// bot at once" collision (same hub, same assumption).
///
/// Deliberately a free function taking the shared handle: awaiting the gate
/// while holding the manager lock would deadlock the running turn out of
/// `finish_dispatch`.
///
/// A delivery that has to wait behind the gate is **logged, not queued**. The
/// pending queue has exactly one writer (`SessionManager::send_routed_intent`)
/// and exactly one clearer (`SessionTask` dequeuing a `SessionMessage::Intent`),
/// and a chat-face turn is neither: it delivers a `ChatMessage` to a session
/// that is idle by the time it gets here, so a queue row written above would
/// have nobody to remove it. What the surface reads instead is the transcript —
/// the row that woke this turn still has no answer, which is the same fact
/// "还有一轮在等" states.
pub async fn chat_turn_gate(
    host: &Arc<Mutex<SubagentHostManager>>,
    chat_key: &str,
) -> tokio::sync::OwnedMutexGuard<()> {
    let gate = host.lock().await.chat_gate(chat_key);
    // The probe is the wait signal: uncontended is the common case and costs
    // one try_lock, contended is worth a log line because the delivery now
    // sits here for the length of a whole turn.
    if let Ok(guard) = gate.clone().try_lock_owned() {
        return guard;
    }
    let waited = std::time::Instant::now();
    let guard = gate.lock_owned().await;
    // A wait here is measured in turns, not milliseconds: the gate is held for
    // a whole chat turn (bounded by `SUBAGENT_TURN_TIMEOUT`), so an operator
    // has to be able to see it in the log at the default level.
    //
    // `ponytail:` the wait is bounded per turn, not in aggregate — k deliveries
    // queued behind a slow chat session wait k turns (and a turn that hangs is
    // capped at `SUBAGENT_TURN_TIMEOUT`). Upgrade path if that ever bites: give
    // the wait its own deadline and answer the delivery — not this row — with
    // the explicit "busy, try again" failure text.
    tracing::warn!(
        chat = %chat_key,
        waited_ms = waited.elapsed().as_millis() as u64,
        "ADR-138: chat turn waited behind the running one"
    );
    guard
}

/// Wait for a started child turn without holding the host-manager mutex.
///
/// Primary signal is the agent-loop terminal chunk (`Done` / `Error` /
/// `Stopped`). Session Idle is only a fallback grace window so a lost
/// chunk cannot hang forever — and Idle alone without a terminal is
/// [`SubagentTurnResult::Failed`] (U7).
pub async fn wait_for_subagent_turn(turn: &mut SubagentTurnWait) -> SubagentTurnResult {
    let Some(mut terminal_rx) = turn.terminal_rx.take() else {
        return SubagentTurnResult::Failed {
            reason: "internal: missing turn terminal channel".into(),
        };
    };
    let status_fut = wait_for_turn_complete(
        turn.status_rx.clone(),
        turn.parent_cancel.as_ref(),
        SUBAGENT_TURN_TIMEOUT,
        Some(AssistantProgressProbe {
            sessions: Arc::clone(&turn.sessions),
            session_id: turn.session_id.clone(),
            baseline: turn.baseline_assistant_fp.clone(),
        }),
    );
    tokio::pin!(status_fut);

    tokio::select! {
        biased;
        term = &mut terminal_rx => {
            match term {
                Ok(t) => map_terminal(t),
                Err(_) => SubagentTurnResult::Failed {
                    reason: "subagent terminal channel closed before reply".into(),
                },
            }
        }
        status = &mut status_fut => {
            match status {
                WaitOutcome::ParentInterrupted => SubagentTurnResult::ParentInterrupted,
                WaitOutcome::Timeout => SubagentTurnResult::Timeout,
                WaitOutcome::Idle => {
                    // AgentLoop marks Idle inside run() before SessionTask
                    // emits Done — so Idle arrives first. Brief grace lets
                    // the chunk bridge deliver the terminal; missing Done
                    // after a real Active→Idle is an explicit Failed (U7).
                    match tokio::time::timeout(
                        Duration::from_millis(500),
                        terminal_rx,
                    )
                    .await
                    {
                        Ok(Ok(t)) => map_terminal(t),
                        Ok(Err(_)) | Err(_) => {
                            if let Some(err) =
                                turn.terminal_hub.take_pending_error(&turn.session_id).await
                            {
                                map_terminal(err)
                            } else {
                                SubagentTurnResult::Failed {
                                    reason: "subagent turn went idle without a terminal reply \
                                             (ADR-135 D12 U7)"
                                        .into(),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn map_terminal(term: TurnTerminal) -> SubagentTurnResult {
    match term {
        TurnTerminal::Done { content } => SubagentTurnResult::Replied { content },
        TurnTerminal::Error {
            user_message,
            detail,
        } => SubagentTurnResult::Failed {
            reason: if detail.is_empty() {
                user_message
            } else {
                format!("{user_message}: {detail}")
            },
        },
        TurnTerminal::Stopped { content } => {
            if content.trim().is_empty() {
                SubagentTurnResult::Failed {
                    reason: "subagent stopped before producing a reply".into(),
                }
            } else {
                SubagentTurnResult::Replied { content }
            }
        }
    }
}

/// Format the in-process tool result: **reply body first**, envelope footer
/// last — so the primary model sees the specialist's answer before metadata.
fn format_in_process_tool_result(
    name: &str,
    session_id: &str,
    conversation_id: &str,
    reply: &str,
) -> String {
    format!(
        "{reply}\n\n---\nSubagent '{name}' (delivery: in-process, session_id: {session_id}, \
         conversation_id: {conversation_id}). For a follow-up in the same conversation pass \
         conversation_id: \"{conversation_id}\"."
    )
}

/// Detect turn completion via conversation growth when status skips Active.
struct AssistantProgressProbe {
    sessions: Arc<Mutex<SessionManager>>,
    session_id: String,
    baseline: (usize, String),
}

impl SubagentHostManager {
    /// Build from a Phase A [`PreparedSubagents`] scan (hosts stay empty).
    pub fn from_prepared(prepared: &PreparedSubagents, cfg: SubagentsConfig) -> Self {
        let mut registry = HashMap::new();
        for entry in &prepared.scan.entries {
            registry.insert(entry.name.clone(), entry.clone());
        }
        Self {
            registry,
            load_errors: prepared.scan.errors.clone(),
            hosts: HashMap::new(),
            cfg,
            shares: None,
            capsule_refs: HashMap::new(),
            card_router: SubagentCardRouter::new(),
            terminal_hub: TurnTerminalHub::new(),
            chat_coords: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            self_weak: None,
            chat_gates: HashMap::new(),
        }
    }

    /// ADR-135 §9.10 R2 #5: hand the chat host's `intent_send` a way back in.
    pub fn set_self_weak(&mut self, weak: std::sync::Weak<Mutex<SubagentHostManager>>) {
        self.self_weak = Some(weak);
    }

    /// ADR-138 §7.3: the serial gate of one chat conversation.
    ///
    /// Take it through [`chat_turn_gate`], never by awaiting inside the
    /// manager lock: a waiting turn would then hold the lock the running turn
    /// needs to call `finish_dispatch`, and neither would ever move.
    fn chat_gate(&mut self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.chat_gates.retain(|k, g| k == key || Arc::strong_count(g) > 1);
        Arc::clone(
            self.chat_gates
                .entry(key.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Shared D12 U4 router — also mirrored on `HttpState` so approval
    /// write-back never waits on the host-manager mutex.
    pub fn card_router(&self) -> Arc<SubagentCardRouter> {
        Arc::clone(&self.card_router)
    }

    /// Conversation JSONL for a child session (P3 read-only view).
    ///
    /// Prefers a live host handle; if the host was reclaimed (D13) falls back
    /// to `{workspace}/conversations/{session_id}.jsonl` on disk so the
    /// capsule transcript remains readable.
    pub async fn session_messages_path(
        &self,
        name: &str,
        session_id: &str,
    ) -> Option<PathBuf> {
        if let Some(host) = self.hosts.get(name) {
            let sm = host.sessions.lock().await;
            if let Some(path) = sm.get_session(session_id).and_then(|h| {
                h.conversation
                    .as_ref()
                    .map(|c| c.session_path().to_path_buf())
            }) {
                return Some(path);
            }
        }
        let parent = self.shares.as_ref()?.parent_work_dir.clone();
        let path = crate::middleware::domain::package::subagents::subagent_workspace_dir(
            &parent, name,
        )
        .join("conversations")
        .join(format!("{session_id}.jsonl"));
        if path.is_file() {
            Some(path)
        } else {
            None
        }
    }

    /// ADR-135 §9.10 R2 #7: the index of the chat session's newest row, straight
    /// off its transcript. This is what a group row cites as its origin.
    async fn chat_session_last_seq(&self, session_id: &str) -> Option<u64> {
        let path = self
            .session_messages_path(CHAT_SUBAGENT_NAME, session_id)
            .await?;
        let page = crate::middleware::domain::conversation::read::read_messages_paginated(
            &path, 0, 1, true,
        )
        .ok()?;
        page.total.checked_sub(1)
    }

    /// Whether `<name>` is in the dual-source registry (ADR-135 D15 Setup guard).
    pub fn catalog_has(&self, name: &str) -> bool {
        self.registry.contains_key(name)
    }

    /// ADR-135 D15/D18: what Setup Prompts & Skills needs for one target.
    ///
    /// [`SetupPromptTarget::package_dir`] is [`SubagentEntry::package_dir`] —
    /// seeded `{parent_work_dir}/subagents/<name>/` or package
    /// `{package_dir}/subagents/<name>/` — **not** the child `…/workspace/`
    /// config dir that Tools/MCP edit.
    pub fn setup_prompt_target(&self, name: &str) -> Result<SetupPromptTarget, SetupTargetError> {
        let name = normalize_subagent_name(name).map_err(SetupTargetError::InvalidName)?;
        let entry = self
            .registry
            .get(&name)
            .ok_or_else(|| SetupTargetError::Unknown(name.clone()))?;
        Ok(SetupPromptTarget {
            package_dir: entry.package_dir.clone(),
            role: entry.agent_role,
            origin: entry.origin,
        })
    }

    /// [`Self::setup_prompt_target`] for a **write**: a package-layer definition
    /// is first copied into the instance layer and the registry re-pointed at
    /// the copy (D2), so the edit lands somewhere a package upgrade will not
    /// overwrite. An instance definition is already writable and returned as-is.
    pub fn setup_prompt_target_writable(
        &mut self,
        name: &str,
        parent_work_dir: &Path,
    ) -> Result<SetupPromptTarget, SetupTargetError> {
        let target = self.setup_prompt_target(name)?;
        if target.origin == SubagentOrigin::Instance {
            return Ok(target);
        }
        let key = normalize_subagent_name(name).map_err(SetupTargetError::InvalidName)?;
        let dir = crate::middleware::domain::package::subagents::materialize_instance_definition(
            &target.package_dir,
            parent_work_dir,
            &key,
        )
        .map_err(|e| SetupTargetError::Io(format!("materialize instance definition: {e}")))?;
        let entry = self
            .registry
            .get_mut(&key)
            .ok_or_else(|| SetupTargetError::Unknown(key.clone()))?;
        entry.package_dir = dir.clone();
        entry.origin = SubagentOrigin::Instance;
        entry.platform_default = false;
        Ok(SetupPromptTarget {
            package_dir: dir,
            role: target.role,
            origin: SubagentOrigin::Instance,
        })
    }

    /// Live child host core, when the host has been constructed.
    pub fn live_host_core(&self, name: &str) -> Option<Arc<AgentCore>> {
        let name = normalize_subagent_name(name).ok()?;
        self.hosts.get(&name).map(|h| Arc::clone(&h.core))
    }

    /// Reload on-disk prompts/skills into a **live child** host.
    ///
    /// Updates the child `AgentCore` + its own [`SessionManager`] only.
    /// Must not use the parent's `dispatch_tx` / `UpdateSystemPrompt` path —
    /// that would rewrite the **execute** agent's system prompt with the
    /// child's identity (Setup → Chat → Reload/Reset bug).
    ///
    /// Returns `Ok(false)` when the host is not constructed yet (disk is
    /// already authoritative for the next `ensure_host`).
    pub async fn reload_live_prompts(&self, name: &str) -> Result<bool, SetupTargetError> {
        let name = normalize_subagent_name(name).map_err(SetupTargetError::InvalidName)?;
        let Some(host) = self.hosts.get(&name) else {
            return Ok(false);
        };
        let entry = self
            .registry
            .get(&name)
            .ok_or_else(|| SetupTargetError::Unknown(name.clone()))?;
        let package_dir = entry.package_dir.clone();
        let work_dir = host.work_dir.clone();
        let core = Arc::clone(&host.core);
        let sessions = Arc::clone(&host.sessions);

        crate::middleware::domain::package::prompt_builder::reload_prompts_into_core(
            &package_dir,
            &core,
        )
        .map_err(|e| SetupTargetError::Io(format!("reload child prompts: {e}")))?;

        let mut sm = sessions.lock().await;
        match crate::middleware::domain::skills::SkillLayers::new(&package_dir, &work_dir).load() {
            Ok(merged) => {
                sm.apply_skill_registry(merged.into_registry());
            }
            Err(error) => {
                tracing::warn!(
                    subagent = %name,
                    %error,
                    "child skill registry reload failed (system prompt still applied)"
                );
            }
        }
        let system_prompt = build_system_prompt(&package_dir)
            .map_err(|e| SetupTargetError::Io(format!("rebuild child system prompt: {e}")))?;
        sm.apply_system_prompt(&system_prompt);
        if let Ok(summary) = crate::middleware::domain::package::prompt_builder::compute_skill_instructions_payload(
            &crate::middleware::domain::skills::SkillLayers::new(&package_dir, &work_dir),
        ) {
            sm.apply_skill_instructions(summary.as_deref());
        }
        tracing::info!(
            subagent = %name,
            prompt_len = system_prompt.len(),
            "ADR-135: reloaded prompts into live child host (not parent dispatch)"
        );
        Ok(true)
    }

    /// ADR-135 D15: ensure the child Setup workspace exists and has seeded
    /// `config/` files **before** the host is ever dispatched.
    ///
    /// Setup UI reads `{work_dir}/subagents/<name>/workspace/config/*` via
    /// `?subagent=`. Those files used to appear only inside [`Self::ensure_host`],
    /// so opening Tools/MCP for a never-dispatched child showed empty lists.
    /// This path is idempotent and does not construct a host.
    ///
    /// `parent_work_dir` is the primary agent's work_dir (HTTP `HttpState.work_dir`).
    pub fn ensure_setup_workspace(
        &self,
        name: &str,
        parent_work_dir: &Path,
    ) -> Result<PathBuf, SetupTargetError> {
        let name = normalize_subagent_name(name).map_err(SetupTargetError::InvalidName)?;
        let entry = self
            .registry
            .get(&name)
            .ok_or_else(|| SetupTargetError::Unknown(name.clone()))?;

        let work_dir = crate::middleware::domain::package::subagents::subagent_workspace_dir(
            parent_work_dir,
            &name,
        );
        std::fs::create_dir_all(work_dir.join("config")).map_err(|e| {
            SetupTargetError::Io(format!("create subagent setup work_dir: {e}"))
        })?;

        let manifest = load_manifest(&entry.package_dir).map_err(|e| {
            SetupTargetError::Io(format!("load subagent manifest for Setup seed: {e}"))
        })?;
        let code_names: Vec<String> = acowork_core::tools::BUILTIN_TOOLS
            .iter()
            .map(|t| t.name.to_string())
            .filter(|n| !is_role_forbidden_tool(entry.agent_role, n))
            .collect();
        let manifest_names: Vec<String> = manifest
            .builtin_tool_names()
            .into_iter()
            .filter(|n| !is_role_forbidden_tool(entry.agent_role, n))
            .collect();

        seed_child_workspace_configs(
            &work_dir,
            Some(parent_work_dir),
            &code_names,
            &manifest_names,
            &manifest.mcp_servers,
            entry.agent_role,
        )
        .map_err(SetupTargetError::Io)?;
        Ok(work_dir)
    }

    /// ADR-135 P3 panel payload: package catalog + load errors + live flags.
    pub fn catalog_snapshot(&self) -> serde_json::Value {
        let mut subagents: Vec<serde_json::Value> = self
            .registry
            .values()
            .map(|e| {
                let caps: Vec<serde_json::Value> = e
                    .capabilities
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "action": c.action,
                            "description": c.description,
                            "has_input_schema": c.has_input_schema,
                            "has_output_schema": c.has_output_schema,
                            "skills": c.skills,
                        })
                    })
                    .collect();
                serde_json::json!({
                    "name": e.name,
                    "display_name": e.display_name,
                    "role": e.role,
                    "description": e.description,
                    "agent_id": e.agent_id,
                    "capabilities": caps,
                    "origin": e.origin.as_str(),
                    "live": self.hosts.contains_key(&e.name),
                    // ADR-135 D17/D19: the orchestration role and what its
                    // forbidden face silently took away — Setup warns on the
                    // chat agent's dropped write / exec tools.
                    "agent_role": e.agent_role.as_str(),
                    "dropped_tools": e.dropped_tools,
                })
            })
            .collect();
        subagents.sort_by(|a, b| {
            let an = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let bn = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            an.cmp(bn)
        });
        let errors: Vec<serde_json::Value> = self
            .load_errors
            .iter()
            .map(|e| {
                serde_json::json!({
                    "name": e.name,
                    "path": e.path.to_string_lossy(),
                    "message": e.message,
                })
            })
            .collect();
        serde_json::json!({
            "enabled": self.cfg.enabled,
            "host_idle_secs": self.cfg.host_idle_secs_or_default(),
            "max_live_hosts": self.cfg.max_live_hosts_or_default(),
            "subagents": subagents,
            "errors": errors,
        })
    }

    /// Install parent provider / permissions / session slot + D12 U4 plane.
    pub fn install_parent_shares(&mut self, shares: ParentShares) {
        self.card_router
            .set_parent_chunk_tx(shares.parent_chunk_tx.clone());
        self.shares = Some(shares);
    }

    /// ADR-042 mirror: push a user-profile update into every live child host
    /// (and the seed used by the next `ensure_host`), so chat sessions keep
    /// the same `## User` block the primary SessionManager just applied.
    pub async fn update_user_identity(
        &mut self,
        profile: Option<acowork_core::protocol::UserProfile>,
    ) {
        if let Some(shares) = self.shares.as_mut() {
            shares.identity_context = profile.as_ref().map(|p| {
                crate::middleware::domain::agent::session::session_manager::format_user_profile_context(
                    p, None,
                )
            });
        }
        for host in self.hosts.values() {
            host.sessions
                .lock()
                .await
                .update_user_identity(profile.clone());
        }
    }

    pub fn shares_installed(&self) -> bool {
        self.shares.is_some()
    }

    pub fn registry_len(&self) -> usize {
        self.registry.len()
    }

    pub fn live_host_count(&self) -> usize {
        self.hosts.len()
    }

    pub fn has_live_host(&self, name: &str) -> bool {
        self.hosts.contains_key(name)
    }

    pub fn cfg(&self) -> &SubagentsConfig {
        &self.cfg
    }

    /// Test/helper: move a live host's idle clock (D13 R3).
    pub fn set_last_turn_ended_for_test(&mut self, name: &str, at: Instant) {
        if let Some(host) = self.hosts.get_mut(name) {
            host.last_turn_ended = at;
        }
    }

    /// D12 U6 / D13 R5: Desktop opened a secondary capsule for this host.
    /// Does not construct a host — only pins an existing (or future) name
    /// against idle reclaim.
    pub fn open_capsule(&mut self, name: &str) {
        let Ok(name) = normalize_subagent_name(name) else {
            return;
        };
        *self.capsule_refs.entry(name).or_insert(0) += 1;
    }

    /// D13 R5: close capsule view only — never kills the host.
    pub fn close_capsule(&mut self, name: &str) {
        let Ok(name) = normalize_subagent_name(name) else {
            return;
        };
        if let Some(count) = self.capsule_refs.get_mut(&name) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.capsule_refs.remove(&name);
            }
        }
    }

    /// ADR-135 D13: drop hosts that satisfy R3 (idle long enough, no active
    /// turn, no open capsule). Preserves `{work_dir}/subagents/<name>/`.
    /// Returns the names that were reclaimed.
    pub async fn reclaim_idle(&mut self) -> Vec<String> {
        let idle_for = Duration::from_secs(self.cfg.host_idle_secs_or_default());
        let mut victims = Vec::new();
        for name in self.hosts.keys().cloned().collect::<Vec<_>>() {
            if self.is_reclaimable(&name, idle_for).await {
                victims.push(name);
            }
        }
        // LRU among reclaimable: oldest last_turn_ended first (stable drop order).
        victims.sort_by_key(|n| {
            self.hosts
                .get(n)
                .map(|h| h.last_turn_ended)
                .unwrap_or_else(Instant::now)
        });
        for name in &victims {
            self.drop_host(name).await;
        }
        victims
    }

    /// Start an in-process turn (host mutex may be released while waiting).
    pub async fn start_dispatch(
        &mut self,
        req: SubagentDispatchRequest,
    ) -> Result<SubagentTurnWait, String> {
        let name = normalize_subagent_name(&req.name)?;
        let entry = self.registry.get(&name).ok_or_else(|| {
            format!("Unknown in-package subagent '{name}'. Check the available-subagents list.")
        })?;
        // ADR-135 D10: validate params against the capability input_schema
        // before constructing / waking a host.
        crate::middleware::domain::package::subagents::validate_subagent_params(
            entry,
            &req.action,
            &req.params,
        )?;
        self.begin_child_turn(
            name,
            TurnBody::Intent {
                action: req.action,
                params: req.params,
            },
            req.conversation_id,
            req.parent_session_id,
        )
        .await
    }

    /// ADR-135 §9 / design 27 §4.2.1: pull the files the human uploaded into
    /// this Chat turn (a pasted screenshot, a paperclip file) out of the Chat
    /// store and into the chat host's own `files/` dir.
    ///
    /// The Intent carries ids only — the bytes live in the Chat store — so the
    /// chat face has to make the same node-auth HTTP hop an execution session
    /// makes, then write them through its own [`AttachmentService`]. That is
    /// what makes the path the turn's attachment hint names a file that is
    /// actually on disk, and what lets a picture's pixels ride the turn instead
    /// of only its filename. Without this the agent is told a name and finds
    /// nothing.
    ///
    /// A failed pull degrades that ONE attachment to "invisible this turn" (the
    /// durable chat row still records it); the turn must still run.
    ///
    /// ponytail: the caller holds the host-manager mutex across the HTTP pull,
    /// so a slow upload stalls the other chat turns. Upgrade path: split out a
    /// `&self` prepare step that hands back `(svc, gateway coords)` and pull
    /// after the lock is released.
    ///
    /// [`AttachmentService`]: crate::service::AttachmentService
    pub async fn pull_chat_uploads(
        &mut self,
        chat_session_id: &str,
        attachment_ids: &[String],
        message_id: &str,
    ) -> Vec<acowork_core::protocol::AttachedItem> {
        if attachment_ids.is_empty() || chat_session_id.is_empty() {
            return Vec::new();
        }
        let Some(shares) = self.shares.clone() else {
            return Vec::new();
        };
        if let Err(e) = self.ensure_host(CHAT_SUBAGENT_NAME).await {
            tracing::warn!(error = %e, "chat uploads: chat host unavailable — pull skipped");
            return Vec::new();
        }
        let Some(svc) = self
            .hosts
            .get(CHAT_SUBAGENT_NAME)
            .and_then(|h| h.core.attachment_service().cloned())
        else {
            tracing::warn!("chat uploads: chat host has no attachment store — pull skipped");
            return Vec::new();
        };
        let gateway_host = shares
            .parent_config
            .gateway_host
            .clone()
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let node_token = shares.parent_config.mqtt_password.clone().unwrap_or_default();
        let mut pulled = Vec::new();
        for aid in attachment_ids {
            match crate::middleware::domain::agent::intent_turn::pull_chat_attachment(
                &gateway_host,
                shares.parent_config.gateway_http_base.as_deref(),
                &node_token,
                &shares.parent_instance_id,
                chat_session_id,
                aid,
                message_id,
            )
            .await
            {
                Ok((filename, mime, bytes)) => pulled.push(
                    crate::middleware::domain::agent::session::session_task::PulledAttachment {
                        filename,
                        mime,
                        bytes,
                    },
                ),
                Err(e) => tracing::warn!(
                    attachment_id = %aid,
                    error = %e,
                    "chat upload pull failed, turn continues without it"
                ),
            }
        }
        crate::middleware::domain::agent::session::session_task::materialize_pulled_attachments(
            Some(&svc),
            chat_session_id,
            pulled,
        )
        .await
    }

    /// ADR-135 D22 / D23: a human's chat turn runs on the chat agent's own
    /// session — the same machinery as an in-process dispatch, except that the
    /// message is the human's words and there is no capability to validate.
    ///
    /// `conversation_id` carries the counterparty (`chat:{private|group}:{peer}`)
    /// so `route_intent_session` finds the same chat session every turn — D22
    /// find-or-create by key, no mapping table.
    pub async fn start_chat_turn(
        &mut self,
        conversation_id: String,
        content: String,
        attached_items: Option<Vec<acowork_core::protocol::AttachedItem>>,
        coords: crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection,
    ) -> Result<SubagentTurnWait, ChatTurnError> {
        self.start_chat_turn_in_topic(conversation_id, content, attached_items, coords, None)
            .await
    }

    /// [`Self::start_chat_turn`] for a turn that answers inside a 多 Bot 协作
    /// topic (ADR-138 §7.2): `panel_root` is the one extra fact the turn needs.
    pub async fn start_chat_turn_in_topic(
        &mut self,
        conversation_id: String,
        content: String,
        attached_items: Option<Vec<acowork_core::protocol::AttachedItem>>,
        coords: crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection,
        panel_root: Option<String>,
    ) -> Result<SubagentTurnWait, ChatTurnError> {
        let name = normalize_subagent_name(CHAT_SUBAGENT_NAME).map_err(ChatTurnError::Failed)?;
        let inbound = crate::middleware::domain::package::subagents::chat_inbound_idempotency_key(
            &coords.chat_row_id,
            "",
        );
        let turn = self
            .begin_child_turn(
                name,
                TurnBody::Chat {
                    content,
                    attached_items,
                    chat_log: coords.chat_session_id.clone(),
                    inbound_message_id: inbound,
                    panel_root,
                },
                Some(conversation_id),
                None,
            )
            .await
            .map_err(|e| {
                if e == "already_seen" {
                    ChatTurnError::AlreadySeen
                } else {
                    ChatTurnError::Failed(e)
                }
            })?;
        // ADR-135 D20 R4: chat-log projection for this turn (write-back +
        // delegated flag). `intent_send` reads it without the manager lock.
        // Execute-session continuation is NOT stored here — the LLM passes
        // `conversation_id` on follow-ups.
        self.chat_coords
            .write()
            .await
            .insert(turn.session_id.clone(), coords);
        Ok(turn)
    }

    /// Route a turn onto a child host and deliver it — the tail every child
    /// turn shares. A dispatch and a human chat turn differ only in the message.
    async fn begin_child_turn(
        &mut self,
        name: String,
        body: TurnBody,
        conversation_id: Option<String>,
        parent_session_id: Option<String>,
    ) -> Result<SubagentTurnWait, String> {
        if self.shares.is_none() {
            return Err(
                "Subagent host shares are not installed yet (parent AgentCore not ready)"
                    .into(),
            );
        }

        let _ = self.reclaim_idle().await;
        self.ensure_host(&name).await?;

        let shares = self.shares.as_ref().expect("checked above").clone();
        let parent_cancel = lookup_parent_cancel(&shares, parent_session_id.as_deref()).await;

        let sessions = {
            let host = self
                .hosts
                .get(&name)
                .ok_or_else(|| format!("subagent host '{name}' missing after ensure"))?;
            Arc::clone(&host.sessions)
        };

        // ADR-135 D15/D22: Chat owns `{…}/subagents/chat/workspace/config/
        // agent_config.json` — seed from THAT file, never from the execute
        // parent's boot/current model. Intent children still inherit the
        // issuing exec session so build_provider_for sees the same key/vault.
        let llm_seed = match &body {
            TurnBody::Chat { .. } => {
                let work_dir = self
                    .hosts
                    .get(&name)
                    .map(|h| h.work_dir.clone())
                    .ok_or_else(|| format!("subagent host '{name}' missing after ensure"))?;
                Some(seed_from_child_agent_config(&work_dir))
            }
            TurnBody::Intent { .. } => {
                lookup_parent_session_seed(&shares, parent_session_id.as_deref()).await
            }
        };

        let message_id = match &body {
            TurnBody::Chat {
                inbound_message_id, ..
            } if !inbound_message_id.trim().is_empty() => inbound_message_id.trim().to_string(),
            _ => Uuid::new_v4().to_string(),
        };
        let conversation_id = conversation_id.unwrap_or_else(|| Uuid::new_v4().to_string());
        // ADR-135 D7: reuse `route_intent_session` so follow-ups on the same
        // conversation_id land in the same child session (history preserved).
        let routing_key = crate::middleware::domain::agent::session::intent_routing::routing_key(
            &conversation_id,
            &message_id,
        );

        // ADR-135 D23: the chat host session answers in a Chat log, and
        // `chat_history_read` reads the group history through that binding.
        // It is recorded as CONTEXT, not as the group-read grant an execution
        // session's binding carries — the chat session is the bot's own
        // memory, and nobody in the group gains read on it (§9.8 #29).
        let chat_log = match &body {
            TurnBody::Chat { chat_log, .. } => chat_log.trim().to_string(),
            TurnBody::Intent { .. } => String::new(),
        };
        let chat_log = (!chat_log.is_empty()).then_some(chat_log);

        // Read parent CWD *before* taking the child SM lock — never
        // child-lock → parent-lock (deadlock with parent cancel / HTTP).
        let parent_ws = if matches!(&body, TurnBody::Chat { .. }) {
            lookup_parent_default_workspace(&shares).await
        } else {
            None
        };

        let (session_id, status_rx, child_cancel, baseline_assistant_fp, terminal_rx) = {
            let mut sm = sessions.lock().await;
            // Chat turns mirror the parent's current project workspace so
            // `## Workspace Environment` / AGENTS.md / file_read resolve
            // against the same dirs the execute surface uses.
            if let Some(ws) = parent_ws.as_deref() {
                sm.set_default_workspace_id(ws);
            }
            let (sid, opened_new) = sm
                .route_intent_session(
                    &routing_key,
                    llm_seed.as_ref().and_then(|s| s.to_session_seed()),
                    None,
                    Some(&shares.parent_instance_id),
                    &[],
                    // ADR-138 §0-9: the chat host session is one per
                    // (agent, group) and belongs to no topic.
                    None,
                )
                .await
                .map_err(|e| format!("failed to open subagent session: {e}"))?;
            if let Some(ws) = parent_ws.as_deref()
                && sm.session_workspace_id(&sid) != ws
            {
                sm.set_session_workspace(&sid, ws);
                sm.update_session_workspace_context(&sid);
            }
            if let Some(chat) = chat_log.as_deref()
                && let Some(handle) = sm.get_session(&sid)
                && let Some(conv) = &handle.conversation
            {
                conv.bind_chat_context(chat);
            }
            // Re-stamp when the seed differs: Chat must track its own
            // agent_config; intent children track the parent exec seed.
            // (A child created under a wrong first-cache pick would otherwise
            // keep failing forever on reuse.)
            ensure_child_session_llm(&sm, &sid, llm_seed.as_ref());
            // ADR-135 D22 §9.8 #20: same group-log message_id must not open a
            // second inbound row on the chat session (Gateway MQTT redelivery).
            if matches!(&body, TurnBody::Chat { .. })
                && let Some(path) = sm.get_session(&sid).and_then(|h| {
                    h.conversation
                        .as_ref()
                        .map(|c| c.session_path().to_path_buf())
                })
                && crate::middleware::domain::package::subagents::jsonl_contains_entry_id(
                    &path, &message_id,
                )
            {
                return Err("already_seen".into());
            }
            let msg = match body {
                TurnBody::Intent { action, params } => {
                    let content = render_intent_message(
                        &shares.parent_instance_id,
                        &action,
                        &params,
                        &message_id,
                        &conversation_id,
                        "",
                        "",
                        "request",
                        "",
                        "",
                    );
                    // Same human projection as Gateway inbound / chat→execute
                    // (IntentDisplayBody: Markdown + foldable source envelope).
                    let display =
                        crate::middleware::domain::agent::intent_turn::render_intent_display(
                            "request", &action, &params,
                        );
                    let surface = TurnSurface::new(
                        String::new(),
                        &message_id,
                        &shares.parent_instance_id,
                        None,
                    );
                    SessionMessage::Intent {
                        content,
                        message_id: message_id.clone(),
                        surface,
                        from: shares.parent_instance_id.clone(),
                        action,
                        repo: String::new(),
                        kind: "request".into(),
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
                    }
                }
                // ADR-135 D22: the chat host's own turn. `chat_host_turn` is
                // the whole contract — no reference row (the answer row the
                // dispatch layer writes is the Chat's row for it) and no
                // interactive card (the chat face has no card surface).
                TurnBody::Chat {
                    content,
                    attached_items,
                    panel_root,
                    ..
                } => SessionMessage::ChatMessage {
                    content,
                    message_id: message_id.clone(),
                    chat_trigger_row_id: String::new(),
                    active_skill: None,
                    attached_items,
                    content_parts: None,
                    // ADR-138 §7.2: the topic rides the turn — the chat host
                    // session is per (agent, group) and knows no topic.
                    surface: TurnSurface::chat_host_turn_in_topic(&message_id, panel_root),
                    speaker: None,
                },
            };
            let handle = sm
                .get_session(&sid)
                .ok_or_else(|| format!("subagent session '{sid}' missing after route"))?;
            // Mark status before deliver so wait can detect Active→Idle that
            // finishes before the wait loop starts (watch coalesces to Idle).
            let mut status_rx = handle.status_rx.clone();
            status_rx.mark_unchanged();
            // Fingerprint BEFORE deliver — after would include the new reply.
            let baseline_assistant_fp = assistant_fingerprint_locked(&sm, &sid);
            // Register Done/Error/Stopped waiter BEFORE deliver so we cannot
            // miss a fast mock turn's terminal chunk.
            let (term_tx, term_rx) = tokio::sync::oneshot::channel();
            self.terminal_hub.register(&sid, term_tx).await;
            if let Err(e) = sm.send_routed_intent(&sid, msg, RoutedIntent::NextTurn) {
                self.terminal_hub.cancel(&sid).await;
                return Err(format!("failed to deliver subagent intent: {e}"));
            }
            let child_cancel = sm.cancel_handle(&sid);
            (sid, status_rx, child_cancel, baseline_assistant_fp, term_rx)
        };

        // D12 U4: bind child→parent projection for the duration of this turn.
        if let Some(parent_sid) = parent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.card_router
                .bind_projection(&session_id, parent_sid, &name)
                .await;
        }

        Ok(SubagentTurnWait {
            name,
            sessions,
            session_id,
            conversation_id,
            baseline_assistant_fp,
            status_rx,
            child_cancel,
            parent_cancel,
            card_router: Arc::clone(&self.card_router),
            terminal_rx: Some(terminal_rx),
            terminal_hub: Arc::clone(&self.terminal_hub),
        })
    }

    /// Finish a turn after [`wait_for_subagent_turn`] (re-acquire host mutex).
    pub async fn finish_dispatch(
        &mut self,
        turn: SubagentTurnWait,
        wait: SubagentTurnResult,
    ) -> Result<SubagentDispatchOk, String> {
        turn.card_router.unbind_projection(&turn.session_id).await;
        // Drop any leftover waiter so a late Done cannot cross turns.
        turn.terminal_hub.cancel(&turn.session_id).await;

        let mut drop_guard = ChildStopOnDrop {
            sessions: Arc::clone(&turn.sessions),
            session_id: turn.session_id.clone(),
            armed: true,
        };

        let outcome = match wait {
            SubagentTurnResult::Replied { content } => {
                drop_guard.disarm();
                Ok(SubagentDispatchOk {
                    content: format_in_process_tool_result(
                        &turn.name,
                        &turn.session_id,
                        &turn.conversation_id,
                        &content,
                    ),
                    session_id: turn.session_id.clone(),
                    conversation_id: turn.conversation_id.clone(),
                })
            }
            SubagentTurnResult::Failed { reason } => {
                drop_guard.disarm();
                Err(format!(
                    "subagent '{}' failed (session_id: {}, conversation_id: {}): {reason}",
                    turn.name, turn.session_id, turn.conversation_id
                ))
            }
            SubagentTurnResult::ParentInterrupted => {
                cancel_child(
                    turn.child_cancel.as_ref(),
                    &turn.session_id,
                    "parent_interrupted",
                );
                drop_guard.disarm();
                Err("parent_interrupted".into())
            }
            SubagentTurnResult::Timeout => {
                cancel_child(turn.child_cancel.as_ref(), &turn.session_id, "timeout");
                drop_guard.disarm();
                Err("timeout".into())
            }
        };
        if let Some(host) = self.hosts.get_mut(&turn.name) {
            host.last_turn_ended = Instant::now();
        }
        let _ = self.reclaim_idle().await;
        outcome
    }

    /// ADR-135 §9.10 R2: write one chat answer row into the group log through
    /// the Gateway relay (`POST /api/intents/chat-append`, `kind = agent_message`).
    ///
    /// The manager owns the write coordinates — its parent shares carry the bot
    /// instance id, the Gateway address and the node token — so the dispatch
    /// layer can write the row without also holding the Runtime config. The
    /// answer row is idempotent by `message_id` (the turn's own message id).
    /// Group-log body for a finished chat-host turn: join every non-empty
    /// assistant text of this turn (skip thought/tool rows), falling back to
    /// the terminal `Done.content` when the transcript has none.
    pub async fn chat_turn_projection_text(
        &self,
        chat_host_session_id: &str,
        terminal: &str,
    ) -> String {
        let Some(host) = self.hosts.get(CHAT_SUBAGENT_NAME) else {
            return terminal.trim().to_string();
        };
        let sm = host.sessions.lock().await;
        let texts = turn_assistant_texts_locked(&sm, chat_host_session_id);
        let refs: Vec<&str> = texts.iter().map(|s| s.as_str()).collect();
        crate::middleware::domain::package::subagents::chat_turn_projection_body(
            &refs, terminal,
        )
    }

    /// ADR-135 §9.10 R2 #3: did this chat turn hand anything to the execute
    /// side? The receipt row is owed only when it did.
    pub async fn chat_delegated(&self, chat_host_session_id: &str) -> bool {
        self.chat_coords
            .read()
            .await
            .get(chat_host_session_id)
            .is_some_and(|c| c.delegated)
    }

    /// Map a user-service Chat log id → the chat host's conversation session
    /// id (D22). Desktop needs this to read live `session_state` /
    /// `context_usage` for the wait line and the usage menu — the two ids are
    /// not the same, and there is no side mapping table.
    ///
    /// Prefer the in-memory chat-log projection map (filled on every
    /// `start_chat_turn`); fall back to a live host session whose
    /// `bind_chat_context` matches.
    pub async fn resolve_chat_host_session(&self, chat_log_id: &str) -> Option<String> {
        let chat = chat_log_id.trim();
        if chat.is_empty() {
            return None;
        }
        {
            let coords = self.chat_coords.read().await;
            if let Some((sid, _)) = coords
                .iter()
                .find(|(_, c)| c.chat_session_id.trim() == chat)
            {
                return Some(sid.clone());
            }
        }
        let host = self.hosts.get(CHAT_SUBAGENT_NAME)?;
        let sm = host.sessions.lock().await;
        sm.find_session_by_chat_log(chat)
    }

    /// Live status of a chat-host session, when the host is resident.
    pub async fn chat_host_session_status(
        &self,
        host_session_id: &str,
    ) -> Option<SessionStatus> {
        let host = self.hosts.get(CHAT_SUBAGENT_NAME)?;
        let sm = host.sessions.lock().await;
        sm.get_session(host_session_id).map(|h| h.status())
    }

    /// ADR-135 D24: trim the Chat host's context window (the Chat usage
    /// menu's trim button).
    ///
    /// The host session lives in the CHILD `SessionManager`, so the primary
    /// dispatch channel answers "Session not found" for it — and the host
    /// itself is reclaimable when idle, so both are revived here. Same
    /// `SessionMessage::CompressAction` the primary path sends: the loop's
    /// `chat_session` branch folds prior-round tool results, slides the
    /// window to ≤10% and pushes a fresh `context_usage`.
    pub async fn compress_chat_host_session(&mut self, session_id: &str) -> Result<(), String> {
        self.ensure_host(CHAT_SUBAGENT_NAME).await?;
        let host = self
            .hosts
            .get(CHAT_SUBAGENT_NAME)
            .ok_or_else(|| "chat host missing after ensure".to_string())?;
        let sessions = Arc::clone(&host.sessions);
        let mut sm = sessions.lock().await;
        if sm
            .ensure_session_active(session_id)
            .await
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err(format!("chat host session not found: {session_id}"));
        }
        sm.send_to_session(
            session_id,
            SessionMessage::CompressAction(CompressionAction::CompressSummary),
        )
        .map_err(|e| format!("compress chat host: {e}"))
    }

    pub async fn append_chat_answer(
        &self,
        chat_session_id: &str,
        to: &str,
        body: &str,
        message_id: &str,
        in_reply_to: &str,
        chat_host_session: &str,
    ) -> Result<(), String> {
        let shares = self
            .shares
            .as_ref()
            .ok_or_else(|| "parent shares not installed".to_string())?;
        let cfg = &shares.parent_config;
        let mut meta = serde_json::json!({ "message_id": message_id });
        if !in_reply_to.is_empty() {
            meta["in_reply_to"] = serde_json::json!(in_reply_to);
        }
        // ADR-135 §9.10 R2 #7: the row cites the chat session row it came from,
        // so the owner can open that transcript read-only and land on it. A row
        // whose citation cannot be resolved is still written — the group reads
        // the words, the citation is the owner's shortcut.
        if !chat_host_session.is_empty()
            && let Some(seq) = self.chat_session_last_seq(chat_host_session).await
        {
            meta["chat_session_id"] = serde_json::json!(chat_host_session);
            meta["chat_seq"] = serde_json::json!(seq);
        }
        crate::middleware::domain::agent::intent_turn::append_chat_row(
            &shares.parent_instance_id,
            cfg.gateway_host.as_deref().unwrap_or("127.0.0.1"),
            cfg.gateway_http_base.as_deref(),
            cfg.mqtt_password.as_deref().unwrap_or(""),
            chat_session_id,
            acowork_core::intent::chat_kinds::AGENT_MESSAGE,
            to,
            body,
            meta,
        )
        .await
    }

    /// ADR-138 D8: queue a host invite until this turn's answer row lands.
    pub async fn queue_topic_invite(
        &self,
        chat_host_session: &str,
        invite: crate::middleware::domain::tools::builtin::intent_send::PendingTopicInvite,
    ) -> bool {
        let coords = self.chat_coords.read().await;
        let Some(proj) = coords.get(chat_host_session) else {
            return false;
        };
        proj.pending_invites.lock().await.push(invite);
        true
    }

    /// ADR-138 D8: queue host conclude until this turn's answer row lands.
    pub async fn queue_topic_conclude(
        &self,
        chat_host_session: &str,
        conclude: crate::middleware::domain::tools::builtin::intent_send::PendingTopicConclude,
    ) -> bool {
        let coords = self.chat_coords.read().await;
        let Some(proj) = coords.get(chat_host_session) else {
            return false;
        };
        *proj.pending_conclude.lock().await = Some(conclude);
        true
    }

    /// Drop deferred invite/conclude when this turn will not append a durable
    /// answer row (blank non-delegated reply, append failure). The tool already
    /// returned `deferred: true`; leaving the queue would silently lose conclude.
    pub async fn discard_pending_topic_actions(&self, chat_host_session: &str) {
        let coords = self.chat_coords.read().await;
        let Some(proj) = coords.get(chat_host_session) else {
            return;
        };
        let n_invites = {
            let mut q = proj.pending_invites.lock().await;
            let n = q.len();
            q.clear();
            n
        };
        let had_conclude = proj.pending_conclude.lock().await.take().is_some();
        if n_invites > 0 || had_conclude {
            tracing::warn!(
                chat_session = %chat_host_session,
                invites = n_invites,
                conclude = had_conclude,
                "ADR-138: discarded deferred topic actions — no durable host answer row"
            );
        }
    }

    /// After [`Self::append_chat_answer`]: deliver deferred `topic` invites
    /// and/or stamp `panel_close` for a deferred conclude on the durable host
    /// row. A pending conclude wins: invites queued in the same turn are
    /// dropped so a final conclusion does not wake participants again.
    pub async fn flush_pending_topic_invites(
        &self,
        chat_host_session: &str,
    ) -> Result<(), String> {
        let (invites, conclude) = {
            let coords = self.chat_coords.read().await;
            let Some(proj) = coords.get(chat_host_session) else {
                return Ok(());
            };
            let conclude = proj.pending_conclude.lock().await.take();
            let invites = if conclude.is_some() {
                // Final conclusion: do not deliver same-turn invites.
                proj.pending_invites.lock().await.clear();
                Vec::new()
            } else {
                std::mem::take(&mut *proj.pending_invites.lock().await)
            };
            (invites, conclude)
        };
        if invites.is_empty() && conclude.is_none() {
            return Ok(());
        }
        let shares = self
            .shares
            .as_ref()
            .ok_or_else(|| "parent shares not installed".to_string())?;
        let cfg = &shares.parent_config;
        let gateway_host = cfg.gateway_host.as_deref().unwrap_or("127.0.0.1");
        let base = cfg
            .gateway_http_base
            .as_deref()
            .map(|b| b.trim_end_matches('/').to_string())
            .unwrap_or_else(|| format!("http://{gateway_host}:19876"));
        let url = format!("{base}/api/intents/topic");
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|e| e.to_string())?;
        let token = cfg.mqtt_password.as_deref().unwrap_or("");
        let chat_session_id = self
            .chat_coords
            .read()
            .await
            .get(chat_host_session)
            .map(|c| c.chat_session_id.clone())
            .unwrap_or_default();
        let mut last_err: Option<String> = None;
        for inv in invites {
            let body = serde_json::json!({
                "action": "invite",
                "sender": shares.parent_instance_id,
                "chat_session_id": chat_session_id,
                "topic": inv.topic,
                "host_row": inv.host_row,
                "participants": inv.participants,
            });
            let mut req = client.post(&url).json(&body);
            if !token.is_empty() {
                req = req.header("X-ACowork-Node-Token", token);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {}
                Ok(resp) => {
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    last_err = Some(format!("topic invite flush {status}: {text}"));
                }
                Err(e) => last_err = Some(format!("topic invite flush request failed: {e}")),
            }
        }
        if let Some(c) = conclude {
            let body = serde_json::json!({
                "action": "conclude",
                "sender": shares.parent_instance_id,
                "chat_session_id": chat_session_id,
                "topic": c.topic,
                "host_row": c.host_row,
                "participants": [],
            });
            let mut req = client.post(&url).json(&body);
            if !token.is_empty() {
                req = req.header("X-ACowork-Node-Token", token);
            }
            match req.send().await {
                Ok(resp) if resp.status().is_success() => {}
                Ok(resp) => {
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    last_err = Some(format!("topic conclude flush {status}: {text}"));
                }
                Err(e) => last_err = Some(format!("topic conclude flush request failed: {e}")),
            }
        }
        match last_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// ADR-135 §9.10 R2 #5: hand the execution result to the chat agent as its
    /// next turn, then write that turn's answer as the group's **result row**
    /// (the receipt row was written when the chat turn that delegated ended).
    ///
    /// If the chat host cannot take the turn or answers empty, still write a
    /// procedural result row from `result` (or [`CHAT_EXEC_RELAY_FAIL_TEXT`])
    /// so the human is never left staring at only the receipt.
    ///
    /// Ordering matters: a fast execute can finish while the chat host is still
    /// Active on the *receipt* turn. Injecting then waiting for Active→Idle
    /// would scrape that receipt answer as the result row. Drain to Idle
    /// before sampling the baseline / injecting, and only accept a scrape
    /// whose assistant fingerprint grew past that baseline.
    pub(crate) async fn deliver_result_to_chat(
        &mut self,
        chat_host_session_id: &str,
        coords: &crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection,
        result: &str,
    ) -> Result<(), String> {
        let message_id = Uuid::new_v4().to_string();
        let fallback_body = {
            let t = result.trim();
            if t.is_empty() {
                CHAT_EXEC_RELAY_FAIL_TEXT.to_string()
            } else {
                t.to_string()
            }
        };

        // Rebind this session's projection onto the forthcoming result row so
        // a mid-inject `topic(conclude|invite)` queues against it — not the
        // stale receipt-row id from the delegating turn. Drop any leftover
        // deferred actions from that earlier turn (they already flushed or
        // were abandoned with the receipt).
        {
            let mut map = self.chat_coords.write().await;
            if let Some(proj) = map.get_mut(chat_host_session_id) {
                proj.answer_row_id = message_id.clone();
                proj.pending_invites.lock().await.clear();
                *proj.pending_conclude.lock().await = None;
            }
        }

        let Some(host) = self.hosts.get(CHAT_SUBAGENT_NAME) else {
            return self
                .append_chat_answer(
                    &coords.chat_session_id,
                    &coords.to,
                    &fallback_body,
                    &message_id,
                    &coords.chat_row_id,
                    "",
                )
                .await
                .map_err(|e| format!("chat host is not live; fallback row failed: {e}"));
        };
        let sessions = Arc::clone(&host.sessions);

        // Drain the receipt / delegating turn before inject so wait_for_turn
        // cannot treat that turn's Idle as the inject turn completing.
        {
            let draining = {
                let sm = sessions.lock().await;
                sm.get_session(chat_host_session_id).and_then(|handle| {
                    let mut rx = handle.status_rx.clone();
                    if !rx.borrow().is_active() {
                        return None;
                    }
                    rx.mark_unchanged();
                    Some(rx)
                })
            };
            if let Some(rx) = draining {
                let _ = wait_for_turn_complete(rx, None, SUBAGENT_TURN_TIMEOUT, None).await;
            }
        }

        let inject = {
            let mut sm = sessions.lock().await;
            let prepared = sm.get_session(chat_host_session_id).map(|handle| {
                let baseline = assistant_fingerprint_locked(&sm, chat_host_session_id);
                let mut rx = handle.status_rx.clone();
                rx.mark_unchanged();
                (rx, baseline)
            });
            match prepared {
                None => None,
                Some((rx, baseline)) => match sm.send_routed_intent(
                    chat_host_session_id,
                    SessionMessage::ChatMessage {
                        content: format!(
                            "[execution side finished this work]\n{result}\n\n\
                             Tell the group what came of it."
                        ),
                        message_id: message_id.clone(),
                        chat_trigger_row_id: String::new(),
                        active_skill: None,
                        attached_items: None,
                        content_parts: None,
                        surface: TurnSurface::chat_host_turn(&message_id),
                        speaker: None,
                    },
                    RoutedIntent::NextTurn,
                ) {
                    Ok(()) => Some((rx, baseline)),
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "ADR-135: result inject into chat session failed — writing fallback row"
                        );
                        None
                    }
                },
            }
        };

        let reply = if let Some((status_rx, baseline)) = inject {
            let _ = wait_for_turn_complete(
                status_rx,
                None,
                SUBAGENT_TURN_TIMEOUT,
                Some(AssistantProgressProbe {
                    sessions: Arc::clone(&sessions),
                    session_id: chat_host_session_id.to_string(),
                    baseline: baseline.clone(),
                }),
            )
            .await;
            let sm = sessions.lock().await;
            let after = assistant_fingerprint_locked(&sm, chat_host_session_id);
            if assistant_fingerprint_grew(&baseline, &after) {
                last_assistant_text_locked(&sm, chat_host_session_id)
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let cited_host = if reply.trim().is_empty() {
            ""
        } else {
            chat_host_session_id
        };
        let body = {
            let t = reply.trim();
            if t.is_empty() {
                fallback_body
            } else {
                t.to_string()
            }
        };
        self.append_chat_answer(
            &coords.chat_session_id,
            &coords.to,
            &body,
            &message_id,
            &coords.chat_row_id,
            cited_host,
        )
        .await?;
        // Same as the human-turn path: deferred topic actions bind to
        // `message_id` and flush only after the result row is durable.
        if let Err(e) = self.flush_pending_topic_invites(chat_host_session_id).await {
            tracing::warn!(
                error = %e,
                chat_session = %chat_host_session_id,
                "ADR-138: deferred topic flush after result row failed"
            );
        }
        Ok(())
    }

    /// Synchronous in-process dispatch (tests / callers that hold the lock).
    pub async fn dispatch(
        &mut self,
        req: SubagentDispatchRequest,
    ) -> Result<SubagentDispatchOk, String> {
        let mut turn = self.start_dispatch(req).await?;
        let wait = wait_for_subagent_turn(&mut turn).await;
        self.finish_dispatch(turn, wait).await
    }

    /// R3 predicates for one named host (must still be live).
    async fn is_reclaimable(&self, name: &str, idle_for: Duration) -> bool {
        // ADR-135 D29: the chat host is always on — a human's next message may
        // arrive at any time and there is no dispatcher to rebuild the host.
        if self.role_of(name) == AgentRole::Chat {
            return false;
        }
        if self.capsule_refs.get(name).copied().unwrap_or(0) > 0 {
            return false;
        }
        let Some(host) = self.hosts.get(name) else {
            return false;
        };
        if host.last_turn_ended.elapsed() < idle_for {
            return false;
        }
        let sm = host.sessions.lock().await;
        !sm.any_session_active()
    }

    /// ADR-135 D17: a live host's role, read from the registry (a host whose
    /// definition vanished from the registry is an ordinary worker).
    fn role_of(&self, name: &str) -> AgentRole {
        self.registry
            .get(name)
            .map(|e| e.agent_role)
            .unwrap_or(AgentRole::Worker)
    }

    /// ADR-135 D29: `max_live_hosts` budgets **workers** — the chat host is
    /// always on and does not take a slot.
    fn live_worker_host_count(&self) -> usize {
        self.hosts
            .keys()
            .filter(|n| self.role_of(n) != AgentRole::Chat)
            .count()
    }

    /// Replace the in-memory registry from a fresh dual-root scan (D16).
    /// Live hosts are left alone; unknown names drop from the catalog only.
    pub fn refresh_registry(&mut self, package_dir: &Path, parent_work_dir: &Path) {
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            package_dir,
            Some(parent_work_dir),
            &self.cfg,
        );
        let mut registry = HashMap::new();
        for entry in &prepared.scan.entries {
            registry.insert(entry.name.clone(), entry.clone());
        }
        self.registry = registry;
        self.load_errors = prepared.scan.errors.clone();
    }

    /// Unload core/sessions/MCP; keep definition + workspace on disk (D13 R2).
    async fn drop_host(&mut self, name: &str) {
        if let Some(host) = self.hosts.remove(name) {
            if let Some(abort) = host.bridge_abort {
                abort.abort();
            }
            // Drop child MCP transports before the SessionManager goes away
            // so stdio children are not left orphaned (ADR-135 §5 debt).
            {
                let mut sessions = host.sessions.lock().await;
                sessions.disconnect_mcp_servers().await;
            }
            crate::middleware::domain::tools::mcp::mcp_status::clear_host(Some(name));
            tracing::info!(
                subagent = %name,
                work_dir = %host.work_dir.display(),
                "ADR-135 D13: reclaimed subagent host (work_dir retained)"
            );
        }
    }

    /// ADR-135: reconnect MCP for a child host from its workspace
    /// `agent_mcp.json`. Used by Setup `PUT /mcp-servers` / `PUT /mcp-tools`
    /// with `?subagent=`.
    ///
    /// When the host is not live yet (Setup toggled MCP before the first
    /// dispatch), construct it first — otherwise ensure/probe can succeed
    /// while `agent_mcp_tools.json` stays empty and the panel shows
    /// "No tools - not connected" forever.
    pub async fn reconnect_host_mcp(&mut self, name: &str) -> Result<(), String> {
        let name = normalize_subagent_name(name)?;
        if !self.hosts.contains_key(&name) {
            tracing::info!(
                subagent = %name,
                "ADR-135: Setup MCP reconnect — constructing child host"
            );
            // `ensure_host` seeds config and runs `connect_host_mcp`.
            return self.ensure_host(&name).await;
        }
        self.connect_host_mcp(&name).await
    }

    /// Connect (or re-connect) MCP for one live child host.
    async fn connect_host_mcp(&mut self, name: &str) -> Result<(), String> {
        let host = self
            .hosts
            .get(name)
            .ok_or_else(|| format!("subagent host '{name}' is not live"))?;
        let work_dir = host.work_dir.clone();
        let sessions = Arc::clone(&host.sessions);
        let node_token = self
            .shares
            .as_ref()
            .and_then(|s| s.parent_config.mqtt_password.clone());
        let gateway_http_base = self
            .shares
            .as_ref()
            .and_then(|s| s.parent_config.gateway_http_base.clone());

        {
            let mut sm = sessions.lock().await;
            sm.disconnect_mcp_servers().await;
        }
        crate::middleware::domain::tools::mcp::mcp_status::clear_host(Some(name));

        // Chat memory defaults are seeded once in `seed_child_workspace_configs`
        // (default-on). Reconnect must honor the user's Tools-panel choice —
        // do not re-activate here.

        let configs =
            crate::middleware::domain::agent::config::load_active_mcp_configs(&work_dir);
        if configs.is_empty() {
            tracing::info!(
                subagent = %name,
                "ADR-135: child MCP — no active servers, tools cleared"
            );
            return Ok(());
        }

        let pass = crate::middleware::domain::tools::mcp_manager::connect_mcp_with_reconcile_and_filter_for_host(
            &work_dir,
            &configs,
            node_token.as_deref(),
            gateway_http_base.as_deref(),
            Some(name),
        )
        .await;

        {
            let mut sm = sessions.lock().await;
            sm.apply_mcp_connection_result(
                pass.registry,
                pass.wrappers,
                pass.specs,
                pass.failures,
            );
        }
        tracing::info!(
            subagent = %name,
            "ADR-135: child MCP connect applied"
        );
        Ok(())
    }

    /// R4: if at `max_live_hosts`, reclaim R3-eligible hosts LRU until there
    /// is room — or give up if every live host is busy / capsule-pinned.
    async fn make_room_for_new_host(&mut self) {
        let max = self.cfg.max_live_hosts_or_default() as usize;
        if max == 0 {
            return;
        }
        let idle_for = Duration::from_secs(self.cfg.host_idle_secs_or_default());
        while self.live_worker_host_count() >= max {
            let mut candidates: Vec<(String, Instant)> = Vec::new();
            for name in self.hosts.keys().cloned().collect::<Vec<_>>() {
                if self.is_reclaimable(&name, idle_for).await
                    && let Some(host) = self.hosts.get(&name)
                {
                    candidates.push((name, host.last_turn_ended));
                }
            }
            candidates.sort_by_key(|(_, t)| *t);
            let Some((victim, _)) = candidates.into_iter().next() else {
                tracing::debug!(
                    live = self.hosts.len(),
                    max,
                    "ADR-135 D13: at max_live_hosts but none reclaimable — allowing temporary over-cap"
                );
                break;
            };
            self.drop_host(&victim).await;
        }
    }

    async fn ensure_host(&mut self, name: &str) -> Result<(), String> {
        if self.hosts.contains_key(name) {
            return Ok(());
        }
        self.make_room_for_new_host().await;
        let entry = self
            .registry
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown subagent '{name}'"))?;
        let shares = self
            .shares
            .as_ref()
            .ok_or_else(|| "parent shares not installed".to_string())?
            .clone();

        // D9: unified child work_dir under …/subagents/<name>/workspace/
        let work_dir = crate::middleware::domain::package::subagents::subagent_workspace_dir(
            &shares.parent_work_dir,
            name,
        );
        std::fs::create_dir_all(work_dir.join("config"))
            .map_err(|e| format!("create subagent work_dir: {e}"))?;

        let mut manifest = load_manifest(&entry.package_dir)
            .map_err(|e| format!("load subagent manifest: {e}"))?;
        manifest.permissions =
            Permission::intersect_sets(&shares.parent_permissions, &manifest.permissions);

        let mut config = shares.parent_config.clone();
        config.work_dir = work_dir.to_string_lossy().into_owned();
        config.package_path = entry.package_dir.to_string_lossy().into_owned();
        config.agent_id = manifest.agent_id.clone();
        // Synthetic instance id — never registered with Gateway / MQTT.
        config.agent_instance_id = Uuid::new_v4().to_string();
        config.mqtt_port = None;
        config.http_port = None;
        config.http_advertise_endpoint = None;

        // Prefer the parent's workspace registry (project dirs + AGENTS.md).
        // Child-local empty resolver is only a test / missing-shares fallback —
        // conversations still live under `work_dir` via SessionManager paths.
        let resolver = shares.parent_resolver.clone().unwrap_or_else(|| {
            Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
                work_dir.to_string_lossy().as_ref(),
            )))
        });
        let shell_jobs = Arc::new(crate::middleware::domain::tools::shell_jobs::ShellJobManager::new(
            &config.work_dir,
        ));
        // Dummy config — intent_send is stripped below (ADR-135 D6: only the
        // primary agent may intent-talk to other primary agents).
        let child_intent = IntentSendConfig {
            instance_id: config.agent_instance_id.clone(),
            gateway_host: config
                .gateway_host
                .clone()
                .unwrap_or_else(|| "127.0.0.1".into()),
            gateway_http_base: config.gateway_http_base.clone(),
            node_token: config.mqtt_password.clone().unwrap_or_default(),
            subagents_catalog: None,
            subagent_host: None,
            // ADR-135 D20 R4: the chat host alone may intent-talk, and only to
            // this bot's own execute agent — holding the link is the whitelist.
            chat_execute: (entry.agent_role == AgentRole::Chat).then(|| {
                crate::middleware::domain::tools::builtin::intent_send::ChatExecuteLink {
                    parent_sessions: shares.parent_sessions.clone(),
                    coords: Arc::clone(&self.chat_coords),
                    instance_id: shares.parent_instance_id.clone(),
                    host: self.self_weak.clone().unwrap_or_default(),
                }
            }),
        };
        let mut registry = ToolRegistry::new();
        for tool in builtin::all_builtin_tools(
            &resolver,
            config.timeouts.tool_http_timeout_ms,
            config.work_dir.clone(),
            child_intent,
            entry.package_dir.clone(),
            builtin::self_evolve::SelfEvolveDeps {
                agent_id: config.agent_instance_id.clone(),
                notifier: None,
                changes: None,
                dispatch: Arc::new(tokio::sync::Mutex::new(None)),
                core_slot: Arc::new(std::sync::RwLock::new(None)),
                subagent_host: None,
                // ADR-134 §5.8: a subagent's MCP probe resolves exactly like
                // its host's (same Node credential, same path to the Gateway).
                node_token: config.mqtt_password.clone(),
                gateway_http_base: config.gateway_http_base.clone(),
            },
            Arc::clone(&shell_jobs),
        ) {
            // D6 / D15: no intent plane, no memory / rag-memory tools on children.
            if is_role_forbidden_tool(entry.agent_role, &tool.name()) {
                continue;
            }
            registry.register(tool);
        }

        let code_names: Vec<String> = registry.all().iter().map(|t| t.name()).collect();
        let manifest_names: Vec<String> = manifest
            .builtin_tool_names()
            .into_iter()
            .filter(|n| !is_role_forbidden_tool(entry.agent_role, n))
            .collect();

        // D15: seed/merge child workspace config (tools / mcp / agent_config).
        let enabled = seed_child_workspace_configs(
            &work_dir,
            Some(shares.parent_work_dir.as_path()),
            &code_names,
            &manifest_names,
            &manifest.mcp_servers,
            entry.agent_role,
        )?;
        let active_tools = registry.activate(&manifest, &resolver, 60, &enabled);

        let system_prompt = build_system_prompt(&entry.package_dir)
            .map_err(|e| format!("build subagent system prompt: {e}"))?;

        // Skills at first host build (same path Setup Reload uses). Without
        // this, `load_skill` is on the chat face but the registry is empty
        // until someone opens Setup → Reload.
        let skill_layers =
            crate::middleware::domain::skills::SkillLayers::new(&entry.package_dir, &work_dir);
        let skill_summary = crate::middleware::domain::package::prompt_builder::compute_skill_instructions_payload(
            &skill_layers,
        )
        .unwrap_or(None);
        let skill_registry = match skill_layers.load() {
            Ok(merged) => Some(merged.into_registry()),
            Err(error) => {
                tracing::warn!(
                    subagent = %name,
                    %error,
                    "child skill registry load failed at ensure_host"
                );
                None
            }
        };

        let mut core = AgentCore::new(
            config.clone(),
            manifest,
            Arc::clone(&shares.provider),
            active_tools,
        );
        // ADR-135 D24: the chat agent's sessions never LLM-summarize — at
        // the compaction line they fold prior-round tools then shift to ≤10%.
        core.chat_session = entry.agent_role == AgentRole::Chat;
        // ADR-046: the child's own `<work_dir>/files/` blob store. Without it
        // the session task can neither inline an attached picture's pixels nor
        // write a Chat upload to disk — the hint would name a path nothing
        // ever created, which is the "找不到这张图片" the chat face reported.
        core.set_attachment_service(Arc::new(
            crate::middleware::domain::chat::attachment_impl::RuntimeAttachmentService::new(
                work_dir.clone(),
            ),
        ));
        // Adopt the full parent provider plane (vault + list + fallback +
        // compat + health) — same Arcs the primary sessions use. Content
        // copies kept missing fields (empty model → 403; then vault → 401).
        if let Some(parent) = shares.parent_core.as_ref() {
            core.share_provider_plane_from(parent);
            // `## Self` must name the bot people address, not the chat
            // package's "Chat" label + synthetic UUID.
            let parent_name = parent.instance_name();
            if !parent_name.trim().is_empty() {
                core.set_instance_name(parent_name);
            }
        } else {
            // Fallback when parent_core was not installed (should not happen
            // in production after Phase B) — still try via the SM slot.
            adopt_provider_plane_via_sessions(&shares, &mut core).await;
        }
        let core = Arc::new(core);

        // Local chunk plane only — bridge rewrites interactive cards onto
        // the parent MQTT session (D12 U4). No child MQTT client.
        let (child_chunk_tx, mut child_chunk_rx) = mpsc::channel::<SessionChunkEvent>(64);

        let sm_config = SessionManagerConfig {
            inbound_channel_capacity: 64,
            system_prompt,
            skill_summary,
            history_max_tokens: config.history_max_tokens,
            package_dir: entry.package_dir.clone(),
            full_tool_specs: core
                .builtin_tools
                .iter()
                .map(|e| {
                    let spec = e.spec();
                    (spec.name, spec.input_schema)
                })
                .collect(),
            chunk_tx: Some(child_chunk_tx),
            session_events: None,
            // Share the parent's snapshot map so Desktop can
            // `fetchSessionState` the chat/worker host UUID and see
            // historical context_usage (ADR-135 D22 cold load).
            session_snapshots: shares.session_snapshots.clone(),
            latest_session: None,
            // Share the parent's config map for the same reason as the
            // snapshot map: the host is an ordinary session, and without this
            // `GET /sessions/{host}/config` 500s forever and
            // `usage_recompute` early-returns on a missing conversation.
            session_configs: shares.session_configs.clone(),
            identity_context: shares.identity_context.clone(),
            protocol_type: Default::default(),
            ..SessionManagerConfig::default()
        };
        let mut sessions = SessionManager::new(Arc::clone(&core), sm_config);
        sessions.set_resolver(resolver);
        if let Some(reg) = skill_registry {
            sessions.apply_skill_registry(reg);
        }
        // Apply the child's own agent_config (first-init seed or Setup edits)
        // onto the live core — same path the primary uses at Phase B.
        if let Ok(Some(cfg)) =
            crate::middleware::domain::agent::config::load_agent_config(&work_dir)
        {
            let overrides =
                crate::middleware::domain::agent::session::session_manager::RuntimeConfigOverrides::from(
                    &cfg,
                );
            if !overrides.is_empty() {
                sessions.apply_runtime_config_override(&overrides);
            }
        }
        // make_mut may have replaced the template Arc — keep host.core in sync.
        let core = sessions.core();
        let sessions = Arc::new(Mutex::new(sessions));

        let router = Arc::clone(&self.card_router);
        let terminal_hub = Arc::clone(&self.terminal_hub);
        let sessions_for_bridge = Arc::clone(&sessions);
        let bridge = tokio::spawn(async move {
            while let Some(evt) = child_chunk_rx.recv().await {
                // D8: complete the in-process waiter from the same Done the
                // SessionTask emits — before U4 card projection.
                terminal_hub.observe(&evt).await;
                router
                    .project_child_event(evt, &sessions_for_bridge)
                    .await;
            }
        });

        self.hosts.insert(
            name.to_string(),
            SubagentHost {
                name: name.to_string(),
                work_dir,
                core,
                sessions,
                last_turn_ended: Instant::now(),
                bridge_abort: Some(bridge.abort_handle()),
            },
        );
        // ADR-135: wire child MCP from the child's agent_mcp.json (scoped
        // status keys). Failures are logged inside the connect funnel —
        // host construction still succeeds so Setup / dispatch can proceed.
        if let Err(e) = self.connect_host_mcp(name).await {
            tracing::warn!(
                subagent = %name,
                error = %e,
                "ADR-135: child MCP connect failed at ensure_host"
            );
        }
        tracing::info!(subagent = %name, "ADR-135: subagent host constructed");
        Ok(())
    }
}

/// The forbidden builtin face for a host of this role (ADR-135 D6 / D15 / D19).
///
/// One call site, one rule: only the chat host gets the D19 write/exec face, so
/// a worker stays exactly as it was. `intent_send` is chat's one door out
/// (D20 R4) — its `ChatExecuteLink` makes `target = "execute"` the only thing
/// it can reach; every other role keeps the worker face, where the tool is
/// absent.
pub(crate) fn is_role_forbidden_tool(role: AgentRole, name: &str) -> bool {
    if role == AgentRole::Chat {
        // D19 fixed face: `intent_send` + read-only `memory_recall` stay;
        // every other child-forbidden name (incl. `memory_store`) is dropped.
        return is_chat_forbidden_builtin_tool(name)
            || (is_child_forbidden_tool(name)
                && name != "intent_send"
                && name != "memory_recall");
    }
    is_child_forbidden_tool(name)
}

/// Tools forbidden on child hosts (ADR-135 D6 + D15).
fn is_child_forbidden_tool(name: &str) -> bool {
    name == "intent_send"
        || name == "rag_query"
        || name.starts_with("memory_")
}

/// ADR-135 D19: the **forbidden face** of `role = chat` — builtin write and
/// execute tools no source may grant it (manifest, `agent_tools.json`, an MCP
/// server, a skill).
///
/// The worker's list above cannot be reused: a child loses `intent_send` and the
/// memory tools, while the chat agent keeps them (that is its fixed face) and
/// loses the write/exec class instead. The reason is the surface, not the tool
/// list: chat is the one face arbitrary group members can drive, so chat text
/// reaching a shell is a prompt injection straight into the execution plane.
///
/// Task / schedule writes live in MCP servers (`pm_*`), not in `BUILTIN_TOOLS`,
/// so they are not nameable here; D19's remaining teeth for them are the MCP
/// whitelist (the chat agent does not inherit the execute agent's MCP list).
pub fn is_chat_forbidden_builtin_tool(name: &str) -> bool {
    matches!(
        name,
        // Execution.
        "bash" | "powershell" | "shell"
            // Writing files.
            | "file_write"
            | "file_edit"
            // Changing itself.
            | "self_evolve"
    )
}

/// Seed/merge child workspace config files under `{work_dir}/config/`.
///
/// When `parent_work_dir` is set, an empty/missing child MCP catalog is
/// mirrored from the parent so Setup can list the same Gateway catalog
/// servers the primary sees (ADR-135 D15: child = configurable subset).
/// Chat hosts additionally activate the parent's official `memory` server
/// (ADR-135 D19 fixed-face `memory_recall`).
/// Returns the resolved builtin tool enable list for activate().
fn seed_child_workspace_configs(
    work_dir: &Path,
    parent_work_dir: Option<&Path>,
    code_names: &[String],
    manifest_names: &[String],
    recommended: &[acowork_core::manifest::McpServerDecl],
    role: AgentRole,
) -> Result<Vec<crate::middleware::domain::agent::config::AgentToolEntry>, String> {
    use crate::middleware::domain::agent::config::{
        all_enabled_tools_config, init_tools_config_from_manifest, load_agent_config,
        load_agent_mcp_config, load_agent_mcp_tools_config, load_agent_tools_config,
        merge_tools_config, save_agent_config, save_agent_mcp_config, save_agent_mcp_tools_config,
        save_agent_tools_config, AgentConfig, AgentMcpConfig, AgentMcpToolsConfig,
        AgentToolsConfig,
    };

    let enabled = match load_agent_tools_config(work_dir) {
        Ok(Some(persisted)) => {
            let merged = merge_tools_config(code_names, &persisted.tools);
            let _ = save_agent_tools_config(
                work_dir,
                &AgentToolsConfig {
                    tools: merged.clone(),
                },
            );
            merged
        }
        Ok(None) => {
            let initial = if manifest_names.is_empty() {
                all_enabled_tools_config(code_names)
            } else {
                init_tools_config_from_manifest(code_names, manifest_names)
            };
            let _ = save_agent_tools_config(
                work_dir,
                &AgentToolsConfig {
                    tools: initial.clone(),
                },
            );
            initial
        }
        Err(e) => {
            tracing::warn!(error = %e, "subagent agent_tools.json parse failed — seeding from manifest");
            if manifest_names.is_empty() {
                all_enabled_tools_config(code_names)
            } else {
                init_tools_config_from_manifest(code_names, manifest_names)
            }
        }
    };

    // ADR-135 D15: child owns its agent_config.json after first materialization.
    // First init only — copy the parent's knobs once; later Setup edits stay
    // on the child and must never be overwritten by a parent sync.
    match load_agent_config(work_dir) {
        Ok(None) => {
            let seeded = parent_work_dir
                .and_then(|p| load_agent_config(p).ok().flatten())
                .map(child_agent_config_from_parent)
                .unwrap_or_default();
            let _ = save_agent_config(work_dir, &seeded);
        }
        Ok(Some(_)) => {
            // Already initialized — leave the child's file alone.
        }
        Err(e) => {
            tracing::warn!(error = %e, "subagent agent_config.json parse failed — seeding defaults");
            let _ = save_agent_config(work_dir, &AgentConfig::default());
        }
    }

    // MCP catalog seed.
    // Workers (D15): mirror the parent's Gateway catalog so Setup is not blank.
    // Chat (D19): do **not** inherit execute's MCP list — start empty and let
    // `seed_chat_memory_defaults` add only the official memory server.
    let parent_mcp = parent_work_dir
        .and_then(|p| load_agent_mcp_config(p).ok().flatten());
    let parent_catalog = parent_mcp
        .as_ref()
        .map(|c| c.catalog.clone())
        .unwrap_or_default();
    let seed_catalog = if role == AgentRole::Chat {
        Vec::new()
    } else {
        parent_catalog.clone()
    };
    match load_agent_mcp_config(work_dir) {
        Ok(None) => {
            let seeded = AgentMcpConfig {
                catalog: seed_catalog,
                local: Vec::new(),
                active_names: None,
                recommended: recommended.to_vec(),
                dismissed: Vec::new(),
                auto_activated: Vec::new(),
            };
            let _ = save_agent_mcp_config(work_dir, &seeded);
        }
        Ok(Some(mut cfg)) => {
            let mut dirty = false;
            // Workers only: fill an empty catalog from the parent once.
            if role != AgentRole::Chat && cfg.catalog.is_empty() && !parent_catalog.is_empty() {
                cfg.catalog = parent_catalog;
                dirty = true;
            }
            // Manifest projection — refresh so package upgrades land.
            if cfg.recommended != recommended {
                cfg.recommended = recommended.to_vec();
                dirty = true;
            }
            if dirty {
                let _ = save_agent_mcp_config(work_dir, &cfg);
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "subagent agent_mcp.json parse failed — reseeding");
            let seeded = AgentMcpConfig {
                catalog: seed_catalog,
                local: Vec::new(),
                active_names: None,
                recommended: recommended.to_vec(),
                dismissed: Vec::new(),
                auto_activated: Vec::new(),
            };
            let _ = save_agent_mcp_config(work_dir, &seeded);
        }
    }

    if load_agent_mcp_tools_config(work_dir)
        .map(|o| o.is_none())
        .unwrap_or(true)
    {
        let _ = save_agent_mcp_tools_config(work_dir, &AgentMcpToolsConfig::default());
    }

    // ADR-135 D19: chat defaults memory on once (server + recall tool);
    // a later Tools-panel off stays off.
    if role == AgentRole::Chat {
        seed_chat_memory_defaults(work_dir, parent_work_dir)?;
    }

    Ok(enabled)
}

/// Chat memory defaults (ADR-135 D19): official `memory` MCP in catalog,
/// activated **once**, with `memory_recall` on / `memory_store` off in
/// `agent_mcp_tools.json`. Uses `auto_activated` so a user who unticks the
/// server (or disables the tool) is not force-reopened on the next seed.
fn seed_chat_memory_defaults(
    work_dir: &Path,
    parent_work_dir: Option<&Path>,
) -> Result<(), String> {
    use crate::middleware::domain::agent::bootstrap_autobio::MEMORY_MCP_NAME;
    use crate::middleware::domain::agent::config::{
        activate_mcp_name, load_agent_mcp_config, load_agent_mcp_tools_config,
        save_agent_mcp_config, save_agent_mcp_tools_config, AgentMcpToolItem,
    };

    let parent_memory = parent_work_dir
        .and_then(|p| load_agent_mcp_config(p).ok().flatten())
        .and_then(|p| {
            p.catalog
                .iter()
                .find(|c| c.name == MEMORY_MCP_NAME)
                .or_else(|| p.local.iter().find(|c| c.name == MEMORY_MCP_NAME))
                .cloned()
        });

    let mut cfg = load_agent_mcp_config(work_dir)
        .map_err(|e| format!("load chat agent_mcp.json: {e}"))?
        .unwrap_or_default();

    if let Some(mem) = parent_memory {
        let in_catalog = cfg.catalog.iter().any(|c| c.name == MEMORY_MCP_NAME);
        let in_local = cfg.local.iter().any(|c| c.name == MEMORY_MCP_NAME);
        if !in_catalog && !in_local {
            cfg.catalog.push(mem);
        }
    }

    let has_memory = cfg.catalog.iter().any(|c| c.name == MEMORY_MCP_NAME)
        || cfg.local.iter().any(|c| c.name == MEMORY_MCP_NAME);
    if !has_memory {
        return Ok(());
    }

    // Default-on once: same reversible pattern as package `auto_activate`.
    let already_seeded = cfg.auto_activated.iter().any(|n| n == MEMORY_MCP_NAME);
    if !already_seeded {
        activate_mcp_name(&mut cfg.active_names, MEMORY_MCP_NAME);
        cfg.auto_activated.push(MEMORY_MCP_NAME.to_string());
        tracing::info!(
            work_dir = %work_dir.display(),
            "ADR-135 D19: chat default-activated official memory MCP (user may turn off)"
        );
    }
    save_agent_mcp_config(work_dir, &cfg)
        .map_err(|e| format!("save chat agent_mcp.json: {e}"))?;

    // Tool defaults: recall on, store off — only when the memory server has
    // no rows yet, so a Tools-panel edit is never overwritten.
    let mut tools = load_agent_mcp_tools_config(work_dir)
        .map_err(|e| format!("load chat agent_mcp_tools.json: {e}"))?
        .unwrap_or_default();
    let needs_tool_seed = tools
        .servers
        .get(MEMORY_MCP_NAME)
        .map(|rows| rows.is_empty())
        .unwrap_or(true);
    if needs_tool_seed {
        tools.servers.insert(
            MEMORY_MCP_NAME.to_string(),
            vec![
                AgentMcpToolItem::new("memory_recall", true),
                AgentMcpToolItem::new("memory_store", false),
            ],
        );
        save_agent_mcp_tools_config(work_dir, &tools)
            .map_err(|e| format!("save chat agent_mcp_tools.json: {e}"))?;
        tracing::info!(
            work_dir = %work_dir.display(),
            "ADR-135 D19: seeded chat memory tool defaults (recall on, store off)"
        );
    }
    Ok(())
}

/// ADR-135 D14 C1: only human Stop cascades; Pause / compaction / etc. do not.
fn parent_cancel_cascades(handle: &CancelHandle) -> bool {
    matches!(
        handle.reason(),
        Some(CancellationReason::UserStop { .. })
    )
}

/// Resolve a parent-cancel select arm (D14 C1 + C6).
///
/// - C6: if the child already returned to idle, keep that reply.
/// - C1: non-`UserStop` cancels stop watching the parent handle.
/// - Returns `Some(outcome)` when the wait should end; `None` to continue
///   (after clearing `watch_parent` for non-cascading cancels).
fn resolve_parent_cancel(
    status_rx: &tokio::sync::watch::Receiver<SessionStatus>,
    saw_active: bool,
    parent_cancel: &CancelHandle,
    watch_parent: &mut bool,
) -> Option<WaitOutcome> {
    // C6: child finished before/as Stop arrived — adopt the reply.
    if saw_active && !status_rx.borrow().is_active() {
        return Some(WaitOutcome::Idle);
    }
    if parent_cancel_cascades(parent_cancel) {
        return Some(WaitOutcome::ParentInterrupted);
    }
    // Pause / SessionClosed / …: do not cascade; ignore further notify.
    *watch_parent = false;
    None
}

async fn wait_for_turn_complete(
    mut status_rx: tokio::sync::watch::Receiver<SessionStatus>,
    parent_cancel: Option<&CancelHandle>,
    timeout: Duration,
    progress: Option<AssistantProgressProbe>,
) -> WaitOutcome {
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut saw_active = status_rx.borrow().is_active();
    // Cleared when a non-UserStop cancel fires so Pause does not spin-select.
    let mut watch_parent = parent_cancel.is_some();

    // Drain a pending watch notify without treating Idle-as-Idle as
    // turn-complete. `emit_session_state` uses send_modify and can wake the
    // receiver while status is still Idle (SessionTask startup, config
    // refresh). That is not Active→Idle. Coalesced Active→Idle before the
    // first poll is covered by the progress probe (assistant growth) or by
    // seeing Active on a later changed().
    if !saw_active && status_rx.has_changed().unwrap_or(false) {
        let st = status_rx.borrow_and_update().clone();
        if st.is_active() {
            saw_active = true;
        }
    }

    // After dispatch the child often stays Idle until AgentLoop promotes
    // status (can be ≫50ms, especially on D7 follow-ups). Never treat
    // "still Idle" as turn-complete without either seeing Active or a new
    // assistant message (progress probe) — that would scrape the previous
    // reply and unbind U4 projections while the new turn is still starting.
    loop {
        if saw_active && !status_rx.borrow().is_active() {
            return WaitOutcome::Idle;
        }
        tokio::select! {
            biased;
            _ = async {
                if watch_parent {
                    if let Some(c) = parent_cancel {
                        c.cancelled().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                if let Some(c) = parent_cancel
                    && let Some(out) =
                        resolve_parent_cancel(&status_rx, saw_active, c, &mut watch_parent)
                {
                    return out;
                }
            }
            _ = &mut deadline => return WaitOutcome::Timeout,
            changed = status_rx.changed() => {
                if changed.is_err() {
                    // Session dropped — if we never saw active, treat as timeout-ish failure path.
                    return if saw_active {
                        WaitOutcome::Idle
                    } else {
                        WaitOutcome::Timeout
                    };
                }
                let active = status_rx.borrow().is_active();
                if active {
                    saw_active = true;
                } else if saw_active {
                    return WaitOutcome::Idle;
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)), if progress.is_some() && !saw_active => {
                if let Some(p) = &progress
                    && !status_rx.borrow().is_active()
                {
                    let fp = assistant_fingerprint(&p.sessions, &p.session_id).await;
                    if assistant_fingerprint_grew(&p.baseline, &fp) {
                        return WaitOutcome::Idle;
                    }
                }
            }
        }
    }
}

async fn lookup_parent_cancel(
    shares: &ParentShares,
    parent_session_id: Option<&str>,
) -> Option<CancelHandle> {
    let sid = parent_session_id?.trim();
    if sid.is_empty() {
        return None;
    }
    let guard = shares.parent_sessions.read().await;
    let sm = guard.as_ref()?;
    let sm = sm.lock().await;
    sm.cancel_handle(sid)
}

/// First-init projection: parent knobs the child may start with.
/// Identity / search stay child-local (D15 hides those in Setup).
fn child_agent_config_from_parent(
    parent: crate::middleware::domain::agent::config::AgentConfig,
) -> crate::middleware::domain::agent::config::AgentConfig {
    crate::middleware::domain::agent::config::AgentConfig {
        default_model: parent.default_model,
        default_provider: parent.default_provider,
        default_reasoning_effort: parent.default_reasoning_effort,
        max_output_tokens: parent.max_output_tokens,
        max_iterations: parent.max_iterations,
        temperature: parent.temperature,
        context_window: parent.context_window,
        shell_approval_threshold: parent.shell_approval_threshold,
        approval_timeout_secs: parent.approval_timeout_secs,
        compression_ratio_threshold: parent.compression_ratio_threshold,
        session_language: parent.session_language,
        ..Default::default()
    }
}

/// Last-resort adopt when [`ParentShares::parent_core`] is missing but the
/// SessionManager slot is already filled (ordering race / older install).
async fn adopt_provider_plane_via_sessions(shares: &ParentShares, child: &mut AgentCore) {
    let guard = shares.parent_sessions.read().await;
    let Some(sm) = guard.as_ref() else {
        return;
    };
    let sm = sm.lock().await;
    child.share_provider_plane_from(&sm.core());
}

/// Parent SessionManager's default workspace id (the project the execute
/// strip is on). `None` when the parent SM is not installed yet.
async fn lookup_parent_default_workspace(shares: &ParentShares) -> Option<String> {
    let guard = shares.parent_sessions.read().await;
    let sm = guard.as_ref()?;
    let sm = sm.lock().await;
    Some(sm.default_workspace_id().to_string())
}

/// LLM wiring inherited from the parent exec turn for one child dispatch.
#[derive(Debug, Clone, Default)]
struct ParentLlmSeed {
    model: Option<String>,
    provider: Option<String>,
    reasoning_effort: Option<String>,
    account_id: Option<String>,
}

impl ParentLlmSeed {
    fn to_session_seed(
        &self,
    ) -> Option<crate::middleware::domain::agent::session::intent_routing::SessionSeed> {
        if self.model.is_none()
            && self.provider.is_none()
            && self.reasoning_effort.is_none()
        {
            return None;
        }
        Some(
            crate::middleware::domain::agent::session::intent_routing::SessionSeed {
                model: self.model.clone(),
                provider: self.provider.clone(),
                workspace: None,
                reasoning_effort: self.reasoning_effort.clone(),
            },
        )
    }
}

/// Seed a Chat (or other child) host from **its own** `agent_config.json`
/// (ADR-135 D15) — not from the execute parent's boot pick.
fn seed_from_child_agent_config(work_dir: &std::path::Path) -> ParentLlmSeed {
    let defaults =
        crate::middleware::domain::agent::config::AgentSessionDefaults::load(work_dir);
    ParentLlmSeed {
        model: defaults.model,
        provider: defaults.provider,
        reasoning_effort: defaults.reasoning_effort,
        account_id: None,
    }
}

/// Build LLM seed from the parent exec session that issued `intent_send`.
///
/// Used for Intent (worker) turns only. Chat uses
/// [`seed_from_child_agent_config`] instead.
async fn lookup_parent_session_seed(
    shares: &ParentShares,
    parent_session_id: Option<&str>,
) -> Option<ParentLlmSeed> {
    let guard = shares.parent_sessions.read().await;
    let sm = guard.as_ref()?;
    let sm = sm.lock().await;

    let mut seed = ParentLlmSeed::default();

    if let Some(sid) = parent_session_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(handle) = sm.get_session(sid)
    {
        if let Some(conv) = &handle.conversation {
            seed.model = conv.model().filter(|s| !s.trim().is_empty());
            seed.provider = conv.provider().filter(|s| !s.trim().is_empty());
            seed.reasoning_effort =
                conv.reasoning_effort().filter(|s| !s.trim().is_empty());
            seed.account_id = conv.account_id().filter(|s| !s.trim().is_empty());
        }
        if seed.model.is_none() {
            let snap = handle.snapshot();
            seed.model = snap.model.filter(|s| !s.trim().is_empty());
            if seed.provider.is_none() {
                seed.provider = snap.provider.filter(|s| !s.trim().is_empty());
            }
            if seed.account_id.is_none() {
                seed.account_id = snap.account_id.filter(|s| !s.trim().is_empty());
            }
        }
    }

    // ADR-110: parent agent_config defaults, then most-recently-active.
    if seed.model.is_none() {
        let defaults =
            crate::middleware::domain::agent::config::AgentSessionDefaults::load(
                &shares.parent_work_dir,
            );
        seed.model = defaults.model;
        if seed.provider.is_none() {
            seed.provider = defaults.provider;
        }
        if seed.reasoning_effort.is_none() {
            seed.reasoning_effort = defaults.reasoning_effort;
        }
    }
    if seed.model.is_none() {
        let (m, p) = sm.current_model_and_provider();
        seed.model = m.filter(|s| !s.trim().is_empty());
        if seed.provider.is_none() {
            seed.provider = p.filter(|s| !s.trim().is_empty());
        }
    }
    if seed.account_id.is_none() {
        seed.account_id = sm.current_account_id();
    }

    if seed.model.is_none()
        && seed.provider.is_none()
        && seed.reasoning_effort.is_none()
        && seed.account_id.is_none()
    {
        return None;
    }
    Some(seed)
}

/// Stamp LLM wiring from the turn seed onto a child session.
///
/// Re-applied when the seed differs so Chat tracks its own agent_config and
/// intent children track the parent exec seed.
fn ensure_child_session_llm(
    sm: &SessionManager,
    session_id: &str,
    seed: Option<&ParentLlmSeed>,
) {
    let Some(seed) = seed else {
        return;
    };
    let Some(model) = seed.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let handle = match sm.get_session(session_id) {
        Some(h) => h,
        None => return,
    };
    let existing = handle
        .conversation
        .as_ref()
        .and_then(|c| c.model())
        .filter(|s| !s.trim().is_empty());
    let existing_provider = handle
        .conversation
        .as_ref()
        .and_then(|c| c.provider())
        .filter(|s| !s.trim().is_empty());
    let seed_provider = seed
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if existing.as_deref() == Some(model) && existing_provider.as_deref() == seed_provider {
        return;
    }
    if let Err(e) = sm.route_model_switch(
        session_id,
        model.to_string(),
        seed.provider.clone(),
        seed.account_id.clone(),
    ) {
        tracing::warn!(
            session_id = %session_id,
            model = %model,
            error = %e,
            "ADR-135: failed to stamp parent model onto child session"
        );
    }
}

fn cancel_child(handle: Option<&CancelHandle>, session_id: &str, reason: &str) {
    if let Some(h) = handle {
        h.cancel(CancellationReason::UserStop {
            source: StopSource::ChatPanel {
                agent_id: "subagent".into(),
                session_id: session_id.to_string(),
            },
            reason: reason.to_string(),
        });
    }
}

/// `(assistant_count, last_assistant_id)` for progress probes.
pub(crate) fn assistant_fingerprint_locked(sm: &SessionManager, session_id: &str) -> (usize, String) {
    let path = match sm.get_session(session_id).and_then(|h| {
        h.conversation
            .as_ref()
            .map(|c| c.session_path().to_path_buf())
    }) {
        Some(p) => p,
        None => return (0, String::new()),
    };
    assistant_fingerprint_from_path(&path)
}

/// True when `after` reflects a new assistant relative to `baseline`
/// (count grew, or same count with a different last id — e.g. replace-in-place).
fn assistant_fingerprint_grew(baseline: &(usize, String), after: &(usize, String)) -> bool {
    after.0 > baseline.0 || (after.0 > 0 && after.0 == baseline.0 && after.1 != baseline.1)
}

/// Last assistant body of a session, read off its transcript.
fn last_assistant_text_locked(sm: &SessionManager, session_id: &str) -> String {
    let Some(path) = sm.get_session(session_id).and_then(|h| {
        h.conversation
            .as_ref()
            .map(|c| c.session_path().to_path_buf())
    }) else {
        return String::new();
    };
    let Ok(page) = read_messages_paginated(&path, 0, 256, true) else {
        return String::new();
    };
    page.messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| m.content.clone())
        .unwrap_or_default()
}

/// Assistant bodies of the latest chat-host turn (after the last user row).
/// Used to project long prose + post-tool follow-up into one group-log body.
fn turn_assistant_texts_locked(sm: &SessionManager, session_id: &str) -> Vec<String> {
    let Some(path) = sm.get_session(session_id).and_then(|h| {
        h.conversation
            .as_ref()
            .map(|c| c.session_path().to_path_buf())
    }) else {
        return Vec::new();
    };
    // from_tail: the turn just finished — its rows sit at the end. 256 is the
    // same window `last_assistant_text_locked` uses; a single chat turn does
    // not outgrow it.
    let Ok(page) = read_messages_paginated(&path, 0, 256, true) else {
        return Vec::new();
    };
    crate::middleware::domain::package::subagents::assistant_texts_of_latest_turn(
        page.messages
            .iter()
            .map(|m| (m.role.as_str(), m.content.as_str())),
    )
    .into_iter()
    .map(|s| s.to_string())
    .collect()
}

/// True when this execute session still has background shell work that will
/// wake another turn (ADR-126 D8). Relaying on the first Idle while jobs are
/// still running projects a mid-flight assistant and then never re-fires when
/// the shell-wake turns finish.
fn execute_has_background_shell_work(sm: &SessionManager, session_id: &str) -> bool {
    let jobs = &sm.core().shell_jobs;
    jobs.has_pending_completions(session_id) || !jobs.list_running(session_id).is_empty()
}

/// Wait until the execute session is Idle **and** has no running/pending
/// background shell jobs. Each shell-wake is a new turn; a single
/// [`wait_for_turn_complete`] returns on the first Idle and would miss the
/// real answer (measured: first Idle at mid-job, final assistant on a later
/// `shell-wake-*` round).
///
/// `baseline` is the fingerprint **before the original dispatch**. Continuations
/// advance an internal probe baseline so each wake is waited for, but the
/// caller's scrape still compares against the original.
async fn wait_execute_quiescent(
    parent: &Arc<Mutex<SessionManager>>,
    session_id: &str,
    baseline: &(usize, String),
) -> WaitOutcome {
    let mut probe_baseline = baseline.clone();
    let mut last = WaitOutcome::Timeout;
    // Bound how many wake cycles we chase so a pathological job loop cannot
    // hold the relay forever. Each cycle still has SUBAGENT_TURN_TIMEOUT.
    for _ in 0..32 {
        let status_rx = {
            let sm = parent.lock().await;
            match sm.get_session(session_id) {
                Some(handle) => {
                    let mut rx = handle.status_rx.clone();
                    rx.mark_unchanged();
                    Some(rx)
                }
                None => return WaitOutcome::Timeout,
            }
        };
        let Some(status_rx) = status_rx else {
            return WaitOutcome::Timeout;
        };
        last = wait_for_turn_complete(
            status_rx,
            None,
            SUBAGENT_TURN_TIMEOUT,
            Some(AssistantProgressProbe {
                sessions: Arc::clone(parent),
                session_id: session_id.to_string(),
                baseline: probe_baseline.clone(),
            }),
        )
        .await;
        match last {
            WaitOutcome::Timeout | WaitOutcome::ParentInterrupted => return last,
            WaitOutcome::Idle => {}
        }
        let (busy, fp) = {
            let sm = parent.lock().await;
            let busy = execute_has_background_shell_work(&sm, session_id);
            let fp = assistant_fingerprint_locked(&sm, session_id);
            (busy, fp)
        };
        if !busy {
            return WaitOutcome::Idle;
        }
        tracing::info!(
            session_id = %session_id,
            "ADR-135: execute Idle with background shell still open — waiting for wake"
        );
        // Next wait must see growth past this interim assistant (or a new Active).
        probe_baseline = fp;
    }
    tracing::warn!(
        session_id = %session_id,
        "ADR-135: execute shell-wake cycles exhausted — relaying latest assistant"
    );
    last
}

/// ADR-135 §9.10 R1/R2: the execute turn's answer is **not** a group row. It
/// goes back into the chat host's session, and the answer that session produces
/// is the result row the group reads (R2 #5).
///
/// `baseline` is the execute session's assistant fingerprint **taken before the
/// turn was dispatched** — sampling it here instead would miss a turn that was
/// already over by the time this task ran, and the probe would then wait for a
/// growth that can no longer happen.
pub(crate) async fn relay_execute_result(
    mgr: Arc<Mutex<SubagentHostManager>>,
    parent_sessions: crate::adapter::http::server::SharedSessionManagerSlot,
    chat_host_session_id: String,
    coords: crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection,
    execute_session_id: String,
    baseline: (usize, String),
) {
    // R2 #5: whatever happens below, the group must get a result row. Silent
    // return used to leave the human on the receipt alone.
    let text = match parent_sessions.read().await.clone() {
        None => {
            tracing::warn!(
                "ADR-135: execute parent SessionManager missing — writing gone fallback"
            );
            CHAT_EXEC_GONE_TEXT.to_string()
        }
        Some(parent) => {
            let session_alive = {
                let sm = parent.lock().await;
                sm.get_session(&execute_session_id).is_some()
            };
            if !session_alive {
                tracing::warn!(
                    session_id = %execute_session_id,
                    "ADR-135: execute session gone before relay — writing gone fallback"
                );
                CHAT_EXEC_GONE_TEXT.to_string()
            } else {
                let outcome =
                    wait_execute_quiescent(&parent, &execute_session_id, &baseline).await;
                // `last_assistant_text` is the latest body, not "this turn's"
                // body — without a fingerprint growth check a timed-out /
                // empty turn reuses the previous assistant as the result.
                let (assistant, grew) = {
                    let sm = parent.lock().await;
                    let after = assistant_fingerprint_locked(&sm, &execute_session_id);
                    let grew = assistant_fingerprint_grew(&baseline, &after);
                    let text = if grew {
                        last_assistant_text_locked(&sm, &execute_session_id)
                    } else {
                        String::new()
                    };
                    (text, grew)
                };
                if !grew || assistant.trim().is_empty() {
                    chat_exec_empty_outcome_text(matches!(outcome, WaitOutcome::Timeout))
                        .to_string()
                } else {
                    assistant
                }
            }
        }
    };

    if let Err(e) = mgr
        .lock()
        .await
        .deliver_result_to_chat(&chat_host_session_id, &coords, &text)
        .await
    {
        // deliver_result_to_chat already tries a procedural group row; a
        // failure here means even that append failed.
        tracing::warn!(
            error = %e,
            "ADR-135: execution result could not be settled into the chat log"
        );
    }
}

async fn assistant_fingerprint(
    sessions: &Mutex<SessionManager>,
    session_id: &str,
) -> (usize, String) {
    let sm = sessions.lock().await;
    assistant_fingerprint_locked(&sm, session_id)
}

fn assistant_fingerprint_from_path(path: &Path) -> (usize, String) {
    let page = match read_messages_paginated(path, 0, 256, true) {
        Ok(p) => p,
        Err(_) => return (0, String::new()),
    };
    let assistants: Vec<_> = page
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .collect();
    let last_id = assistants
        .last()
        .map(|m| m.id.clone())
        .unwrap_or_default();
    (assistants.len(), last_id)
}

/// On drop (tool future cancelled / panic), Stop the child session (D14).
struct ChildStopOnDrop {
    sessions: Arc<Mutex<SessionManager>>,
    session_id: String,
    armed: bool,
}

impl ChildStopOnDrop {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ChildStopOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Ok(sm) = self.sessions.try_lock() else {
            return;
        };
        if let Some(h) = sm.cancel_handle(&self.session_id) {
            h.cancel(CancellationReason::UserStop {
                source: StopSource::Test,
                reason: "parent_tool_dropped".into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::providers::mock::MockProvider;
    use tempfile::tempdir;

    #[test]
    fn d19_chat_forbidden_face_drops_the_write_and_exec_builtins() {
        let kept: Vec<&str> = acowork_core::tools::BUILTIN_TOOLS
            .iter()
            .map(|t| t.name)
            .filter(|n| !is_chat_forbidden_builtin_tool(n))
            .collect();
        for gone in [
            "bash",
            "powershell",
            "shell",
            "file_write",
            "file_edit",
            "self_evolve",
        ] {
            assert!(!kept.contains(&gone), "{gone} is forbidden for role=chat");
        }
        // The fixed face survives. GET-only for `http_request` is a parameter
        // rule, not a name rule, so the name stays.
        for stays in [
            "intent_send",
            "chat_history_read",
            "ask_user_question",
            "file_read",
            "glob_search",
            "http_request",
            "load_skill",
        ] {
            assert!(
                kept.contains(&stays),
                "{stays} must stay available to role=chat"
            );
        }
    }

    #[test]
    fn d19_role_face_selects_the_right_forbidden_list() {
        // The write/exec class is chat-only forbidden: a worker keeps it.
        assert!(is_role_forbidden_tool(AgentRole::Chat, "file_write"));
        assert!(!is_role_forbidden_tool(AgentRole::Worker, "file_write"));
        // D20 R4: chat keeps `intent_send`; its link is the whitelist.
        assert!(!is_role_forbidden_tool(AgentRole::Chat, "intent_send"));
        assert!(is_role_forbidden_tool(AgentRole::Worker, "intent_send"));
        assert!(!is_role_forbidden_tool(AgentRole::Chat, "chat_history_read"));
        assert!(!is_role_forbidden_tool(AgentRole::Worker, "chat_history_read"));
        // D19 fixed face: chat keeps read-only recall; store stays off both
        // (worker has no memory tools; chat drops the write half).
        assert!(!is_role_forbidden_tool(AgentRole::Chat, "memory_recall"));
        assert!(is_role_forbidden_tool(AgentRole::Chat, "memory_store"));
        assert!(is_role_forbidden_tool(AgentRole::Worker, "memory_recall"));
        assert!(is_role_forbidden_tool(AgentRole::Worker, "memory_store"));
    }

    #[tokio::test]
    async fn r2_a_group_row_cites_the_newest_row_of_the_chat_session() {
        // ADR-135 §9.10 R2 #7: a group row cites `(chat_session_id, seq)` — the
        // seq being the newest row of the chat host session it was written from.
        let dir = tempdir().unwrap();
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("ok")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        let file = work
            .path()
            .join("subagents")
            .join(CHAT_SUBAGENT_NAME)
            .join("workspace")
            .join("conversations")
            .join("sess-1.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            concat!(
                r#"{"id":"r0","ts":"2026-01-01T12:00:00.000Z","role":"user","content":"do it"}"#,
                "\n",
                r#"{"id":"r1","ts":"2026-01-01T12:00:01.000Z","role":"assistant","content":"on it"}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(mgr.chat_session_last_seq("sess-1").await, Some(1));
        // A session with no transcript cannot be cited — the row is still
        // written, it just carries no citation.
        assert_eq!(mgr.chat_session_last_seq("nope").await, None);
    }

    /// A provider that answers by what it is **asked**, not by call order.
    ///
    /// The chat host and the execute agent share one `Provider` (provider-plane
    /// share), so a positional script would be a race between two loops that
    /// run at the same time: the delegation runs the execute turn while the
    /// chat loop is still finishing its own.
    struct TurnScript;

    fn turn_script_answer(
        request: &acowork_core::providers::traits::ChatRequest,
    ) -> acowork_core::providers::traits::ChatResponse {
        use acowork_core::providers::traits::{ChatResponse, FunctionCall, ToolCall, UsageInfo};
        let text = |s: &str| ChatResponse {
            content: s.to_string(),
            usage: Some(UsageInfo {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                ..Default::default()
            }),
            ..Default::default()
        };
        let says = |needle: &str| request.messages.iter().any(|m| m.content.contains(needle));
        if request.messages.len() == 1 && says("Generate a session title") {
            return text("写 notes.txt");
        }
        // The delegated execute turn sees the rendered intent envelope.
        if says("write-file") {
            return text("notes.txt 已经写好");
        }
        // The chat session's second turn is the execution result coming back.
        if says("[execution side finished this work]") {
            return text("写好了，notes.txt 已经落盘");
        }
        // A tool result is already in the chat history → the receipt answer.
        if request
            .messages
            .iter()
            .any(|m| m.role == acowork_core::providers::traits::MessageRole::Tool)
        {
            return text("已经交给执行面了，写完我回来告诉你");
        }
        ChatResponse {
            content: String::new(),
            tool_calls: Some(vec![ToolCall {
                id: "call_mock_1".into(),
                call_type: "function".into(),
                function: FunctionCall {
                    name: "intent_send".into(),
                    arguments: r#"{"target":"execute","action":"write-file","params":{"path":"notes.txt"}}"#
                        .into(),
                },
            }]),
            usage: Some(UsageInfo {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[async_trait::async_trait]
    impl acowork_core::providers::traits::Provider for TurnScript {
        fn name(&self) -> &str {
            "turn-script"
        }

        async fn chat(
            &self,
            request: acowork_core::providers::traits::ChatRequest,
        ) -> acowork_core::error::Result<acowork_core::providers::traits::ChatResponse> {
            Ok(turn_script_answer(&request))
        }

        async fn chat_stream(
            &self,
            request: acowork_core::providers::traits::ChatRequest,
        ) -> acowork_core::error::Result<
            Box<
                dyn futures_core::Stream<
                        Item = acowork_core::providers::traits::StreamEvent,
                    > + Send,
            >,
        > {
            use acowork_core::providers::traits::StreamEvent;
            let resp = turn_script_answer(&request);
            let mut events = Vec::with_capacity(2);
            if !resp.content.is_empty() {
                events.push(StreamEvent::Content(resp.content.clone()));
            }
            events.push(StreamEvent::Finished(resp));
            Ok(Box::new(futures_util::stream::iter(events)))
        }

        async fn chat_token_count(
            &self,
            messages: &[acowork_core::providers::traits::ChatMessage],
        ) -> acowork_core::error::Result<u64> {
            Ok(messages.iter().map(|m| m.content.len() as u64 / 4).sum())
        }
    }

    /// ADR-135 §9.10 R2 #1/#3/#5/#7: a chat turn that delegates leaves the group
    /// **two** rows and nothing else — the receipt (the chat turn's own answer)
    /// and the result row (what the chat session says once the execute turn
    /// came back) — and both cite a row of the chat transcript that exists.
    ///
    /// Real `SubagentHostManager`, real chat host session, real parent
    /// `SessionManager` (the delegation is in-process), scripted
    /// `MockProvider`, and a stub HTTP server where the Gateway would be — the
    /// Runtime's only peer on that path.
    #[tokio::test]
    async fn r2_a_delegated_chat_turn_writes_a_receipt_and_a_result_row() {
        use crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection;

        const INSTANCE: &str = "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d";
        const GROUP: &str = "group-chat-7";

        // The Gateway, as far as this path is concerned: a sink for chat-append.
        let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/intents/chat-append",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(body);
                    axum::Json(serde_json::json!({ "ok": true }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &cfg,
        );
        let work = tempdir().unwrap();

        // The execute agent's own SessionManager — where the delegation lands.
        let parent_core = Arc::new(AgentCore::new(
            RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base.clone()),
                ..RuntimeConfig::default()
            },
            acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.parent"
                version = "1.0.0"
                name = "Parent"
                description = "p"
                author = "test"
                runtime_version = "0.1.0"
                [llm]
                provider = "mock"
                model = "test-model"
                "#,
            )
            .unwrap(),
            Arc::new(TurnScript),
            vec![],
        ));
        let mut parent_sm = SessionManager::new(parent_core, SessionManagerConfig::default());
        parent_sm.set_resolver(Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            work.path().to_string_lossy().as_ref(),
        ))));
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(Some(Arc::new(Mutex::new(parent_sm)))));

        let mgr = Arc::new(Mutex::new(SubagentHostManager::from_prepared(&prepared, cfg)));
        mgr.lock().await.set_self_weak(Arc::downgrade(&mgr));
        mgr.lock().await.install_parent_shares(ParentShares {
            provider: Arc::new(TurnScript),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base.clone()),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: INSTANCE.into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let coords = ChatLogProjection {
            chat_session_id: GROUP.into(),
            to: "human-1".into(),
            chat_row_id: "row-1".into(),
            ..Default::default()
        };
        let mut turn = mgr
            .lock()
            .await
            .start_chat_turn("chat:group:g7".into(), "帮我写好 notes.txt".into(), None, coords)
            .await
            .expect("chat turn starts");
        let chat_session_id = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        let reply = match &wait {
            SubagentTurnResult::Replied { content } => content.clone(),
            other => panic!("chat turn did not reply: {other:?}"),
        };
        mgr.lock()
            .await
            .finish_dispatch(turn, wait)
            .await
            .expect("chat turn finishes");
        let delegated = mgr.lock().await.chat_delegated(&chat_session_id).await;
        assert!(delegated, "the chat turn really called intent_send");
        let receipt = crate::middleware::domain::package::subagents::chat_turn_row_text(
            &reply, delegated,
        )
        .expect("a delegating chat turn owes the group a row");
        mgr.lock()
            .await
            .append_chat_answer(GROUP, "human-1", &receipt, "msg-1", "row-1", &chat_session_id)
            .await
            .expect("receipt row reaches the gateway");

        // The result row is written by the relay the delegation spawned.
        let mut rows = Vec::new();
        for _ in 0..400 {
            rows = seen.lock().unwrap().clone();
            if rows.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            rows.len(),
            2,
            "receipt + result, nothing in between: {rows:#?}"
        );
        assert_eq!(rows[0]["body"], receipt.as_str(), "first row is the receipt");
        assert_eq!(
            rows[1]["body"], "写好了，notes.txt 已经落盘",
            "second row is the chat session's answer to the execution result"
        );
        for row in &rows {
            assert_eq!(row["chat_session_id"], GROUP);
            assert_eq!(row["to"], "human-1");
            assert_eq!(
                row["meta"]["chat_session_id"], chat_session_id.as_str(),
                "the row names the chat session it came from: {row}"
            );
            assert_eq!(row["meta"]["in_reply_to"], "row-1");
        }
        let (first_seq, second_seq) = (
            rows[0]["meta"]["chat_seq"].as_u64().expect("receipt cit"),
            rows[1]["meta"]["chat_seq"].as_u64().expect("result cit"),
        );
        assert!(
            second_seq > first_seq,
            "the result row cites a later transcript row ({first_seq} -> {second_seq})"
        );

        // Both citations land on the row the chat agent actually spoke.
        let path = mgr
            .lock()
            .await
            .session_messages_path(CHAT_SUBAGENT_NAME, &chat_session_id)
            .await
            .expect("chat session transcript on disk");
        let page = read_messages_paginated(&path, 0, 500, false).expect("transcript reads");
        for (seq, needle) in [(first_seq, "已经交给执行面了"), (second_seq, "已经落盘")] {
            let cited = &page.messages[seq as usize];
            assert_eq!(cited.role, "assistant", "cited row {seq} is a chat answer");
            assert!(
                cited.content.contains(needle),
                "cited row {seq} is the answer it wrote, got: {}",
                cited.content
            );
        }
    }

    /// ADR-135 D22: a human's chat turn is an ordinary session turn — and the
    /// **attachments are part of it**. A turn whose whole content is a picture
    /// or a workspace reference carries no words at all, and `SessionTask`
    /// drops an empty `ChatMessage` that has no attachments: without this the
    /// group would show the file and the chat agent would never hear about it.
    #[tokio::test]
    async fn a_chat_turn_carries_the_humans_attached_items() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let file = work.path().join("notes.txt");
        std::fs::write(&file, "hello").unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("看到了")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let mut turn = mgr
            .start_chat_turn(
                "chat:group:g3".into(),
                String::new(),
                Some(vec![acowork_core::protocol::AttachedItem::AttachedFile {
                    abs_path: file.to_string_lossy().into(),
                    name: "notes.txt".into(),
                    client_id: None,
                }]),
                Default::default(),
            )
            .await
            .expect("chat turn starts");
        let chat_session_id = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        let reply = match &wait {
            SubagentTurnResult::Replied { content } => content.clone(),
            other => panic!("an attachment-only chat turn never reached the agent: {other:?}"),
        };
        assert!(reply.contains("看到了"), "the chat agent answered: {reply}");
        mgr.finish_dispatch(turn, wait).await.expect("turn ends");
        assert!(
            mgr.session_messages_path(CHAT_SUBAGENT_NAME, &chat_session_id)
                .await
                .is_some(),
            "the chat session kept a transcript for the turn"
        );
    }

    /// ADR-135 §9 + design 27 §4.2.1: a pasted screenshot reaches the chat
    /// agent as a REAL file in the chat host's own `files/` dir. The Intent
    /// carries the attachment id only, so the chat face has to pull the bytes
    /// over the Gateway hop and write them through its own blob store — the
    /// regression was a chat turn whose hint named a path nothing ever created,
    /// so the agent answered "找不到这张图片".
    #[tokio::test]
    async fn a_chat_upload_lands_in_the_chat_hosts_files_dir() {
        let app = axum::Router::new().route(
            "/api/intents/chat-attachments/{target}/{sid}/{aid}/{mid}",
            axum::routing::get(|| async {
                (
                    [
                        (axum::http::header::CONTENT_TYPE, "image/png"),
                        (
                            axum::http::header::CONTENT_DISPOSITION,
                            "attachment; filename=\"screenshot-1.png\"",
                        ),
                    ],
                    b"\x89PNG\r\n\x1a\n".to_vec(),
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("看到了")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let items = mgr
            .pull_chat_uploads("cs-1", &["att-1".to_string()], "m-1")
            .await;
        let document_id = match items.as_slice() {
            [acowork_core::protocol::AttachedItem::ImageUpload { document_id, .. }] => {
                document_id.clone()
            }
            other => panic!("the uploaded screenshot never became an image attachment: {other:?}"),
        };
        let work_dir = mgr
            .live_host_core(CHAT_SUBAGENT_NAME)
            .expect("chat host built")
            .config
            .work_dir
            .clone();
        let on_disk = std::path::PathBuf::from(&work_dir).join("files").join(
            crate::service::attachment::on_disk_name(
                &document_id,
                "png",
                "screenshot-1.png",
            ),
        );
        assert!(
            on_disk.exists(),
            "the path the turn's hint names must be on disk: {}",
            on_disk.display()
        );
    }

    /// ADR-135 §9.8 #17 (D19): a chat turn that answers on its own mints no
    /// execution session and puts no `execution_round` row on the group log —
    /// the group's only row is the answer the caller appends. (The read-only
    /// MCP half of #17 still needs an MCP fixture; this pins the half that
    /// says an answer is not an execution.)
    #[tokio::test]
    async fn a_chat_turn_that_answers_alone_mints_no_execution() {
        const INSTANCE: &str = "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1e";

        let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/intents/chat-append",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(body);
                    axum::Json(serde_json::json!({ "ok": true }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &cfg,
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("我自己答就行")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base.clone()),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: INSTANCE.into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let mut turn = mgr
            .start_chat_turn(
                "chat:group:g-answer".into(),
                "随便聊聊".into(),
                None,
                Default::default(),
            )
            .await
            .expect("chat turn starts");
        let chat_session_id = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        match &wait {
            SubagentTurnResult::Replied { content } => {
                assert!(content.contains("我自己答就行"), "the chat agent answered: {content}")
            }
            other => panic!("the chat turn never answered: {other:?}"),
        }
        mgr.finish_dispatch(turn, wait).await.expect("turn ends");

        assert!(
            !mgr.chat_delegated(&chat_session_id).await,
            "no intent_send means no delegation"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "an answer mints no execution_round row: {:?}",
            seen.lock().unwrap()
        );
    }

    /// ADR-135 D22 / D23: the chat host's session is bound to the Chat log it
    /// answers in — that binding is what `chat_history_read` reads the group
    /// history through — and the turn still writes NO reference row there,
    /// even though the binding is present. The two facts used to hang off one
    /// field (`TurnSurface::chat_session_id`), so filling the surface to get
    /// the first also got the second; `TurnSurface::in_chat` is the split.
    ///
    /// The visibility assertion is the other half: the chat session is the
    /// bot's own memory, so the binding must NOT stamp the `Members` grant an
    /// execution session's binding stamps (D22 / §9.8 #29).
    #[tokio::test]
    async fn d23_a_chat_turn_is_bound_to_its_chat_log_and_still_writes_no_row() {
        const INSTANCE: &str = "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1f";
        const GROUP: &str = "chat-log-7";

        let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/intents/chat-append",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(body);
                    axum::Json(serde_json::json!({ "ok": true }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &cfg,
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("群里是这样说的")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base.clone()),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: INSTANCE.into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let coords = crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection {
            chat_session_id: GROUP.into(),
            to: "human-1".into(),
            chat_row_id: "row-1".into(),
            ..Default::default()
        };
        let mut turn = mgr
            .start_chat_turn("chat:group:g-bound".into(), "大家怎么看".into(), None, coords)
            .await
            .expect("chat turn starts");
        let chat_session_id = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        mgr.finish_dispatch(turn, wait).await.expect("turn ends");

        let (bound, visibility) = {
            let host = mgr.hosts.get(CHAT_SUBAGENT_NAME).expect("chat host is live");
            let sm = host.sessions.lock().await;
            let conv = sm
                .get_session(&chat_session_id)
                .and_then(|h| h.conversation.clone())
                .expect("the chat session has a conversation");
            (conv.chat_session_id(), conv.visibility())
        };
        assert_eq!(
            bound.as_deref(),
            Some(GROUP),
            "the chat session answers in this Chat log — chat_history_read reads the group through it"
        );
        assert_ne!(
            visibility,
            Some(acowork_core::session_meta::SessionVisibility::Members),
            "the chat session is the bot's memory: the group gains no read on it"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "being bound to the Chat log does not make the turn owe it a reference row: {:?}",
            seen.lock().unwrap()
        );
    }

    /// ADR-135 D19 / #17: the chat agent's OWN read-only MCP server is
    /// reachable — it does not inherit the execute agent's list, and the
    /// forbidden face only takes builtins — and answering through it mints no
    /// execution. That is the MCP half of "a read-only question produces no
    /// execution session".
    ///
    /// The model stand-in decides by REQUEST SHAPE rather than arrival order:
    /// the session-title call runs on a spawned task and would otherwise steal
    /// the next scripted response (`MockProvider` is a global queue).
    #[tokio::test]
    async fn a_chat_turn_answering_through_a_read_only_mcp_tool_mints_no_execution() {
        use acowork_core::providers::traits::{
            ChatMessage, ChatRequest, ChatResponse, FunctionCall, Provider, StreamEvent, ToolCall,
        };
        const INSTANCE: &str = "9a1c7b04-6f2d-4e58-9c31-7b2a5d0e4f18";
        const ANSWER: &str = "看完笔记了：42";

        struct ChatFaceProvider;

        impl ChatFaceProvider {
            fn answer(request: &ChatRequest) -> ChatResponse {
                // The spawned title request is one lone user message.
                if request.messages.len() == 1
                    && request.messages[0]
                        .content
                        .contains("Generate a session title")
                {
                    return ChatResponse {
                        content: "群聊".to_string(),
                        ..Default::default()
                    };
                }
                // Tool result in hand → answer. Otherwise reach for the tool.
                let after_tool = request
                    .messages
                    .iter()
                    .any(|m| m.role == acowork_core::providers::traits::MessageRole::Tool);
                if after_tool {
                    return ChatResponse {
                        content: ANSWER.to_string(),
                        ..Default::default()
                    };
                }
                ChatResponse {
                    tool_calls: Some(vec![ToolCall {
                        id: "call_mock_1".to_string(),
                        call_type: "function".to_string(),
                        function: FunctionCall {
                            name: "mcp_stub__read_note".to_string(),
                            arguments: "{}".to_string(),
                        },
                    }]),
                    ..Default::default()
                }
            }
        }

        #[async_trait::async_trait]
        impl Provider for ChatFaceProvider {
            fn name(&self) -> &str {
                "mock"
            }

            async fn chat(&self, request: ChatRequest) -> acowork_core::error::Result<ChatResponse> {
                Ok(Self::answer(&request))
            }

            async fn chat_stream(
                &self,
                request: ChatRequest,
            ) -> acowork_core::error::Result<Box<dyn futures_core::Stream<Item = StreamEvent> + Send>>
            {
                Ok(Box::new(futures_util::stream::iter(vec![
                    StreamEvent::Finished(Self::answer(&request)),
                ])))
            }

            async fn chat_token_count(&self, messages: &[ChatMessage]) -> acowork_core::error::Result<u64> {
                Ok(messages.iter().map(|m| m.content.len() as u64 / 4).sum())
            }
        }

        // A minimal streamable-HTTP MCP server: handshake, one tool, one call.
        let tool_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_sink = Arc::clone(&tool_calls);
        let mcp = axum::Router::new().route(
            "/mcp",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let calls_sink = Arc::clone(&calls_sink);
                async move {
                    let id = body.get("id").cloned();
                    let method = body.get("method").and_then(|m| m.as_str()).unwrap_or("");
                    if id.is_none() {
                        // `notifications/initialized`: no response body expected.
                        return axum::Json(serde_json::Value::Null);
                    }
                    if method == "tools/call" {
                        calls_sink.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let result = match method {
                        "initialize" => serde_json::json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "stub", "version": "1.0.0" },
                        }),
                        "tools/list" => serde_json::json!({
                            "tools": [{
                                "name": "read_note",
                                "description": "Read a note",
                                "inputSchema": { "type": "object", "properties": {} },
                            }],
                        }),
                        "tools/call" => serde_json::json!({
                            "content": [{ "type": "text", "text": "note body: 42" }],
                        }),
                        other => panic!("unexpected MCP method: {other}"),
                    };
                    axum::Json(serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id.unwrap(),
                        "result": result,
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mcp_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, mcp).await;
        });

        let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let gateway = axum::Router::new().route(
            "/api/intents/chat-append",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(body);
                    axum::Json(serde_json::json!({ "ok": true }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, gateway).await;
        });

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        let work = tempdir().unwrap();
        // The chat agent's OWN MCP list (D19: it does not inherit the execute
        // agent's) — written before the host boots, the way Setup writes it.
        let child_ws = work
            .path()
            .join("subagents")
            .join(CHAT_SUBAGENT_NAME)
            .join("workspace");
        crate::middleware::domain::agent::config::save_agent_mcp_config(
            &child_ws,
            &crate::middleware::domain::agent::config::AgentMcpConfig {
                catalog: vec![acowork_core::protocol::McpServerConfigDef {
                    name: "stub".into(),
                    transport: acowork_core::protocol::McpTransportDef::Http,
                    url: Some(format!("{mcp_base}/mcp")),
                    ..Default::default()
                }],
                active_names: Some(vec!["stub".into()]),
                ..Default::default()
            },
        )
        .unwrap();

        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &cfg,
        );
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(ChatFaceProvider),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base.clone()),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: INSTANCE.into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let mut turn = mgr
            .start_chat_turn(
                "chat:group:g-mcp".into(),
                "帮我读一下那条笔记".into(),
                None,
                Default::default(),
            )
            .await
            .expect("chat turn starts");
        let chat_session_id = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        match &wait {
            SubagentTurnResult::Replied { content } => assert!(
                content.contains("42"),
                "the chat agent answered from the tool: {content}"
            ),
            other => panic!("the chat turn never answered: {other:?}"),
        }
        mgr.finish_dispatch(turn, wait).await.expect("turn ends");

        assert_eq!(
            tool_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the chat agent called its own MCP tool"
        );
        assert!(
            !mgr.chat_delegated(&chat_session_id).await,
            "a read-only MCP answer is still an answer: no delegation"
        );
        assert!(
            seen.lock().unwrap().is_empty(),
            "answering through an MCP tool mints no execution_round row: {:?}",
            seen.lock().unwrap()
        );
    }

    fn write_child_pkg(root: &Path, name: &str) {
        let dir = root.join("subagents").join(name);
        std::fs::create_dir_all(dir.join("prompts")).unwrap();
        std::fs::write(
            dir.join("manifest.toml"),
            format!(
                r#"
agent_id = "com.test.{name}"
version = "1.0.0"
name = "{name}"
description = "test specialist"
author = "test"
runtime_version = "0.1.0"

[llm]
provider = "mock"
model = "test-model"

[[permissions]]
type = "Shell"
"#
            ),
        )
        .unwrap();
        std::fs::write(dir.join("prompts").join("dialog.md"), "You are a specialist.\n").unwrap();
    }

    fn parent_manifest_perms() -> Vec<Permission> {
        vec![Permission::Shell, Permission::Network(None)]
    }

    #[tokio::test]
    async fn dispatch_unknown_name_fails() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("hello from child")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        let err = mgr
            .dispatch(SubagentDispatchRequest {
                name: "nope".into(),
                action: "x".into(),
                params: serde_json::json!({}),
                conversation_id: None,
                parent_session_id: None,
            })
            .await
            .unwrap_err();
        assert!(err.contains("Unknown"), "{err}");
    }

    #[tokio::test]
    async fn dispatch_sync_returns_mock_reply() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        assert!(!prepared.scan.entries.is_empty());
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("hello from child")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        let ok = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({"q": "ping"}),
                conversation_id: None,
                parent_session_id: None,
            })
            .await
            .expect("dispatch");
        assert!(
            ok.content.contains("hello from child"),
            "tool result must carry Done body, got: {}",
            ok.content
        );
        assert!(
            ok.content.contains("delivery: in-process"),
            "{}",
            ok.content
        );
        // Body before envelope footer (primary model reads the answer first).
        let body_at = ok.content.find("hello from child").expect("body");
        let footer_at = ok.content.find("---\nSubagent").expect("footer");
        assert!(body_at < footer_at, "reply must precede envelope footer");
    }

    #[tokio::test]
    async fn parent_cancel_returns_parent_interrupted() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        // Build a tiny parent SessionManager so cancel_handle lookup works.
        let parent_core = Arc::new(AgentCore::new(
            RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.parent"
                version = "1.0.0"
                name = "Parent"
                description = "p"
                author = "test"
                runtime_version = "0.1.0"
                [llm]
                provider = "mock"
                model = "test-model"
                "#,
            )
            .unwrap(),
            Arc::new(MockProvider::single_text("parent")),
            vec![],
        ));
        let mut parent_sm = SessionManager::new(parent_core, SessionManagerConfig::default());
        let parent_resolver = Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            work.path().to_string_lossy().as_ref(),
        )));
        parent_sm.set_resolver(parent_resolver);
        let parent_sid = parent_sm.create_session().await.unwrap();
        if let Some(h) = parent_sm.cancel_handle(&parent_sid) {
            h.cancel(CancellationReason::UserStop {
                source: StopSource::Test,
                reason: "test".into(),
            });
        }
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(Some(Arc::new(Mutex::new(parent_sm)))));

        mgr.install_parent_shares(ParentShares {
            // Slow/infinite provider is unnecessary — pre-cancelled parent wins.
            provider: Arc::new(MockProvider::single_text("should not matter")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let err = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({}),
                conversation_id: None,
                parent_session_id: Some(parent_sid),
            })
            .await
            .unwrap_err();
        assert_eq!(err, "parent_interrupted");
    }

    fn boot_mgr(
        pkg: &Path,
        work: &Path,
        cfg: SubagentsConfig,
        reply: &str,
    ) -> SubagentHostManager {
        let prepared =
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(pkg, None, &cfg);
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text(reply)),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        mgr
    }

    #[test]
    fn catalog_snapshot_lists_entries_and_errors() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        // Broken sibling → load error.
        let bad = dir.path().join("subagents").join("!!bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("manifest.toml"), "not = valid [[[").unwrap();
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared =
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
                dir.path(),
                None,
                &cfg,
            );
        let mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let snap = mgr.catalog_snapshot();
        assert_eq!(snap["enabled"], true);
        assert_eq!(snap["subagents"][0]["name"], "researcher");
        assert_eq!(snap["subagents"][0]["origin"], "package");
        assert_eq!(snap["subagents"][0]["live"], false);
        // ADR-135 D17/D19: Setup reads the role off this list — a target's
        // forbidden-face losses travel with it.
        assert_eq!(snap["subagents"][0]["agent_role"], "worker");
        assert_eq!(snap["subagents"][0]["dropped_tools"], serde_json::json!([]));
        assert!(
            snap["errors"].as_array().map(|a| !a.is_empty()).unwrap_or(false),
            "errors={}",
            snap["errors"]
        );
    }

    #[tokio::test]
    async fn d13_idle_reclaim_keeps_workdir_and_rebuilds() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                host_idle_secs: Some(0),
                max_live_hosts: Some(3),
            },
            "round-one",
        );
        mgr.dispatch(SubagentDispatchRequest {
            name: "researcher".into(),
            action: "research".into(),
            params: serde_json::json!({}),
            conversation_id: None,
            parent_session_id: None,
        })
        .await
        .expect("dispatch");
        // host_idle_secs=0 → post-dispatch reclaim drops the host.
        assert!(!mgr.has_live_host("researcher"));
        let work_dir = work
            .path()
            .join("subagents")
            .join("researcher")
            .join("workspace");
        assert!(work_dir.is_dir(), "work_dir must survive reclaim");
        // Marker file: reclaim must not wipe the directory.
        std::fs::write(work_dir.join("kept.txt"), b"alive").unwrap();

        let ok = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({}),
                conversation_id: None,
                parent_session_id: None,
            })
            .await
            .expect("redispatch");
        assert!(ok.content.contains("delivery: in-process"));
        assert!(work_dir.join("kept.txt").is_file());
    }

    #[tokio::test]
    async fn d29_chat_host_is_never_reclaimed_and_takes_no_budget_slot() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "chat");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                host_idle_secs: Some(0),
                max_live_hosts: Some(1),
            },
            "chat reply",
        );
        mgr.ensure_host("chat").await.expect("chat host");
        assert!(mgr.has_live_host("chat"));
        // host_idle_secs = 0 reclaims any idle worker at once; the chat host is
        // always on (D29), and it does not occupy the worker budget.
        assert!(mgr.reclaim_idle().await.is_empty());
        assert!(mgr.has_live_host("chat"));
        assert_eq!(mgr.live_worker_host_count(), 0);
    }

    /// Chat must inherit the parent's project workspaces + current CWD +
    /// `## User` identity — otherwise `file_read` / `work_dir_name` say
    /// "no workspaces are configured" while Execute works fine.
    #[tokio::test]
    async fn chat_host_inherits_parent_workspaces_and_identity() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), CHAT_SUBAGENT_NAME);
        let work = tempdir().unwrap();
        let project = tempdir().unwrap();
        std::fs::create_dir_all(work.path().join("config")).unwrap();
        std::fs::write(
            work.path().join("config").join("agent_workspaces.json"),
            format!(
                r#"{{
                    "additional_dirs": [{{
                        "id": "ws-proj",
                        "path": {},
                        "alias": "demo-project",
                        "access": "read-write",
                        "added_at": "2026-05-01T00:00:00Z",
                        "last_active": true
                    }}]
                }}"#,
                serde_json::to_string(&project.path().to_string_lossy()).unwrap()
            ),
        )
        .unwrap();

        let parent_resolver = Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            work.path().to_string_lossy().as_ref(),
        )));
        assert!(
            !parent_resolver
                .read()
                .unwrap()
                .user_workspaces()
                .is_empty(),
            "fixture must load a user workspace"
        );

        let parent_core = Arc::new(AgentCore::new(
            RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.parent"
                version = "1.0.0"
                name = "ParentBot"
                description = "p"
                author = "test"
                runtime_version = "0.1.0"
                [llm]
                provider = "mock"
                model = "test-model"
                "#,
            )
            .unwrap(),
            Arc::new(MockProvider::single_text("parent")),
            vec![],
        ));
        parent_core.set_instance_name("ParentBot");
        let mut parent_sm = SessionManager::new(Arc::clone(&parent_core), SessionManagerConfig::default());
        parent_sm.set_resolver(Arc::clone(&parent_resolver));
        parent_sm.set_default_workspace_id("ws-proj");
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(Some(Arc::new(Mutex::new(parent_sm)))));

        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let identity = "## User\nLanguage: zh-CN\nTimezone: Asia/Shanghai\n";
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("chat ok")),
            parent_core: Some(Arc::clone(&parent_core)),
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: Some(Arc::clone(&parent_resolver)),
            identity_context: Some(identity.into()),
            session_snapshots: None,
            session_configs: None,
        });

        let mut turn = mgr
            .start_chat_turn(
                "chat:group:ws-inherit".into(),
                "工作区有哪些".into(),
                None,
                Default::default(),
            )
            .await
            .expect("chat turn");
        let sid = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        let _ = mgr.finish_dispatch(turn, wait).await.expect("chat done");

        let host = mgr.hosts.get(CHAT_SUBAGENT_NAME).expect("chat host");
        assert_eq!(
            host.core.instance_name(),
            "ParentBot",
            "## Self must name the parent bot, not the Chat package label"
        );
        let sm = host.sessions.lock().await;
        assert_eq!(
            sm.session_workspace_id(&sid),
            "ws-proj",
            "chat session CWD must track the parent's project workspace"
        );
        assert_eq!(sm.identity_context(), Some(identity));
        let resolver = sm.resolver().expect("chat host must have a resolver");
        assert!(
            Arc::ptr_eq(&resolver, &parent_resolver),
            "chat host must share the parent's WorkspaceResolver Arc"
        );
        let ctx = crate::middleware::domain::tools::workspace_resolver::format_workspace_context_for_session(
            &resolver.read().unwrap(),
            "ws-proj",
        );
        assert!(
            ctx.contains("### Available Workspaces"),
            "workspace prompt must list Available Workspaces:\n{ctx}"
        );
        assert!(
            ctx.contains("demo-project"),
            "workspace prompt must include the parent project alias:\n{ctx}"
        );
        assert!(
            !ctx.contains("no workspaces are configured"),
            "must not claim empty workspaces:\n{ctx}"
        );
    }

    #[tokio::test]
    async fn d13_capsule_ref_blocks_reclaim() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                host_idle_secs: Some(300),
                max_live_hosts: Some(3),
            },
            "pinned",
        );
        mgr.dispatch(SubagentDispatchRequest {
            name: "researcher".into(),
            action: "research".into(),
            params: serde_json::json!({}),
            conversation_id: None,
            parent_session_id: None,
        })
        .await
        .expect("dispatch");
        assert!(mgr.has_live_host("researcher"));
        mgr.open_capsule("researcher");
        mgr.set_last_turn_ended_for_test(
            "researcher",
            Instant::now() - Duration::from_secs(10_000),
        );
        let reclaimed = mgr.reclaim_idle().await;
        assert!(reclaimed.is_empty(), "capsule must pin host: {reclaimed:?}");
        assert!(mgr.has_live_host("researcher"));

        mgr.close_capsule("researcher");
        let reclaimed = mgr.reclaim_idle().await;
        assert_eq!(reclaimed, vec!["researcher".to_string()]);
        assert!(!mgr.has_live_host("researcher"));
    }

    #[tokio::test]
    async fn d13_max_live_hosts_lru_evicts_idle() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "alpha");
        write_child_pkg(dir.path(), "beta");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                host_idle_secs: Some(300),
                max_live_hosts: Some(1),
            },
            "lru",
        );
        mgr.dispatch(SubagentDispatchRequest {
            name: "alpha".into(),
            action: "x".into(),
            params: serde_json::json!({}),
            conversation_id: None,
            parent_session_id: None,
        })
        .await
        .expect("alpha");
        assert!(mgr.has_live_host("alpha"));
        mgr.set_last_turn_ended_for_test("alpha", Instant::now() - Duration::from_secs(10_000));

        mgr.dispatch(SubagentDispatchRequest {
            name: "beta".into(),
            action: "x".into(),
            params: serde_json::json!({}),
            conversation_id: None,
            parent_session_id: None,
        })
        .await
        .expect("beta");
        assert!(mgr.has_live_host("beta"));
        assert!(
            !mgr.has_live_host("alpha"),
            "alpha should be LRU-reclaimed to make room"
        );
        assert!(
            work.path()
                .join("subagents")
                .join("alpha")
                .join("workspace")
                .is_dir(),
            "evicted host work_dir retained"
        );
    }

    /// Chat-host turns never bind a U4 projection — telemetry must still
    /// reach the parent MQTT plane under the CHILD session id, or Desktop
    /// has no phase word and falls back to "working on it".
    #[tokio::test]
    async fn child_telemetry_forwards_without_a_projection_binding() {
        let (parent_tx, mut parent_rx) = mpsc::channel::<SessionChunkEvent>(8);
        let router = SubagentCardRouter::new();
        router.set_parent_chunk_tx(Some(parent_tx));
        let sessions = Arc::new(Mutex::new(SessionManager::new(
            Arc::new(AgentCore::new(
                RuntimeConfig::default(),
                acowork_core::AgentManifest::from_toml(
                    r#"
                    agent_id = "com.test.parent"
                    version = "1.0.0"
                    name = "Parent"
                    description = "p"
                    author = "test"
                    runtime_version = "0.1.0"
                    [llm]
                    provider = "mock"
                    model = "test-model"
                    "#,
                )
                .unwrap(),
                Arc::new(MockProvider::single_text("ok")),
                vec![],
            )),
            SessionManagerConfig::default(),
        )));
        // No bind_projection — mirrors start_chat_turn (parent_session_id = None).
        router
            .project_child_event(
                SessionChunkEvent {
                    session_id: "chat-host-sid".into(),
                    event: ChunkEvent::SessionStateChanged {
                        state: acowork_core::mqtt_proto::SessionState {
                            agent_id: "parent".into(),
                            session_id: "chat-host-sid".into(),
                            status: r#"{"status":"tool_executing","detail":{"tools":["chat_history_read"]}}"#.into(),
                            ..Default::default()
                        },
                    },
                },
                &sessions,
            )
            .await;
        let evt = parent_rx.recv().await.expect("telemetry forwarded");
        assert_eq!(evt.session_id, "chat-host-sid", "must keep the child sid");
        assert!(matches!(
            evt.event,
            ChunkEvent::SessionStateChanged { .. }
        ));
    }

    fn record_complete(sid: &str, message_id: &str) -> ChunkEvent {
        ChunkEvent::RecordComplete {
            session_id: sid.to_string(),
            role: "tool_result".into(),
            message_id: message_id.to_string(),
            content: "{}".into(),
            tool_name: "intent_send".into(),
            tool_call_id: message_id.to_string(),
            is_error: false,
            seq: 1,
            metadata: None,
            record: crate::middleware::domain::conversation::AppendedRow {
                identity: crate::middleware::domain::conversation::RecordIdentity {
                    block_id: message_id.to_string(),
                    open: false,
                },
                ts: "2026-12-30T00:00:00.000Z".into(),
            },
        }
    }

    /// The chat→execute delegation cards are read from the chat host's own
    /// transcript, so an unprojected child's `record_complete` must reach the
    /// parent plane (under the CHILD sid) — it is the signal Desktop re-reads
    /// the host log on. A projected child's rows stay dropped: republishing
    /// them would double-write the parent execution session's transcript.
    #[tokio::test]
    async fn child_record_complete_forwards_only_without_a_projection() {
        let (parent_tx, mut parent_rx) = mpsc::channel::<SessionChunkEvent>(8);
        let router = SubagentCardRouter::new();
        router.set_parent_chunk_tx(Some(parent_tx));
        let sessions = Arc::new(Mutex::new(SessionManager::new(
            Arc::new(AgentCore::new(
                RuntimeConfig::default(),
                acowork_core::AgentManifest::from_toml(
                    r#"
                    agent_id = "com.test.parent"
                    version = "1.0.0"
                    name = "Parent"
                    description = "p"
                    author = "test"
                    runtime_version = "0.1.0"
                    [llm]
                    provider = "mock"
                    model = "test-model"
                    "#,
                )
                .unwrap(),
                Arc::new(MockProvider::single_text("ok")),
                vec![],
            )),
            SessionManagerConfig::default(),
        )));

        router
            .project_child_event(
                SessionChunkEvent {
                    session_id: "chat-host-sid".into(),
                    event: record_complete("chat-host-sid", "call-1"),
                },
                &sessions,
            )
            .await;
        let evt = parent_rx.recv().await.expect("host record forwarded");
        assert_eq!(evt.session_id, "chat-host-sid", "must keep the child sid");
        assert!(matches!(evt.event, ChunkEvent::RecordComplete { .. }));

        router.bind_projection("worker-sid", "parent-sid", "researcher").await;
        router
            .project_child_event(
                SessionChunkEvent {
                    session_id: "worker-sid".into(),
                    event: record_complete("worker-sid", "call-2"),
                },
                &sessions,
            )
            .await;
        assert!(
            parent_rx.try_recv().is_err(),
            "a projected child's record must not be republished"
        );
    }

    #[tokio::test]
    async fn d12_u4_projects_approval_onto_parent_chunk_tx() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let (parent_tx, mut parent_rx) = mpsc::channel::<SessionChunkEvent>(8);
        let prepared =
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
                dir.path(),
                None,
                &SubagentsConfig {
                    enabled: true,
                    ..Default::default()
                },
            );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("ok")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: Some(parent_tx),
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        // Empty child SessionManager — deliver path consumes the pending
        // entry even when the child sid is gone (returns true).
        let parent_core = Arc::new(AgentCore::new(
            RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.parent"
                version = "1.0.0"
                name = "Parent"
                description = "p"
                author = "test"
                runtime_version = "0.1.0"
                [llm]
                provider = "mock"
                model = "test-model"
                "#,
            )
            .unwrap(),
            Arc::new(MockProvider::single_text("parent")),
            vec![],
        ));
        let sessions = Arc::new(Mutex::new(SessionManager::new(
            parent_core,
            SessionManagerConfig::default(),
        )));
        let router = mgr.card_router();
        router
            .bind_projection("child-sid", "parent-sid", "researcher")
            .await;
        router
            .project_child_event(
                SessionChunkEvent {
                    session_id: "child-sid".into(),
                    event: ChunkEvent::ToolApprovalNeeded {
                        request_id: "req-1".into(),
                        tool_name: "bash".into(),
                        action: "echo hi".into(),
                        risk_level: "Medium".into(),
                        reason: "shell".into(),
                        tool_call_id: "tc-1".into(),
                        approval_timeout_secs: 60,
                    },
                },
                &sessions,
            )
            .await;
        let evt = parent_rx.recv().await.expect("projected event");
        assert_eq!(evt.session_id, "parent-sid");
        match evt.event {
            ChunkEvent::ToolApprovalNeeded { request_id, .. } => {
                assert_eq!(request_id, "req-1");
            }
            other => panic!("unexpected event: {other:?}"),
        }
        let delivered = router
            .deliver_projected_answer(
                "req-1",
                InboundMessage::ApprovalDecision {
                    request_id: "req-1".into(),
                    approved: true,
                    allow_all_session: false,
                    reason: None,
                    session_id: "parent-sid".into(),
                },
            )
            .await;
        assert!(delivered, "request_id must route to child");
        assert!(
            !router
                .deliver_projected_answer(
                    "req-1",
                    InboundMessage::ApprovalDecision {
                        request_id: "req-1".into(),
                        approved: false,
                        allow_all_session: false,
                        reason: None,
                        session_id: "parent-sid".into(),
                    },
                )
                .await
        );
    }

    /// D6: child hosts never expose intent_send.
    #[tokio::test]
    async fn child_host_omits_intent_send() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("hello from child")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        // First dispatch builds the host.
        let _ = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({"q": "ping"}),
                conversation_id: None,
                parent_session_id: None,
            })
            .await
            .expect("dispatch");
        let host = mgr.hosts.get("researcher").expect("host");
        let names: Vec<String> = host.core.builtin_tools.iter().map(|t| t.name()).collect();
        assert!(
            !names.iter().any(|n| n == "intent_send"),
            "child must not register intent_send; got {names:?}"
        );
        assert!(
            !names.iter().any(|n| n.starts_with("memory_") || n == "rag_query"),
            "child must not register memory/rag tools; got {names:?}"
        );
        assert!(
            host.work_dir.ends_with(
                std::path::Path::new("subagents")
                    .join("researcher")
                    .join("workspace")
            ),
            "work_dir must be …/subagents/<name>/workspace; got {}",
            host.work_dir.display()
        );
        assert!(
            host.work_dir.join("config").join("agent_tools.json").is_file(),
            "child workspace must seed agent_tools.json"
        );
        assert!(
            host.work_dir.join("config").join("agent_config.json").is_file(),
            "child workspace must seed agent_config.json"
        );
    }

    /// D7: same conversation_id reuses the child session.
    #[tokio::test]
    async fn dispatch_reuses_conversation_session() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("hello from child")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        let conv = "conv-reuse-1".to_string();
        let first = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({"q": "one"}),
                conversation_id: Some(conv.clone()),
                parent_session_id: None,
            })
            .await
            .expect("first");
        let second = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({"q": "two"}),
                conversation_id: Some(conv.clone()),
                parent_session_id: None,
            })
            .await
            .expect("second");
        assert_eq!(first.session_id, second.session_id);
        assert_eq!(first.conversation_id, conv);
        assert_eq!(second.conversation_id, conv);
    }

    /// ADR-135 D22: a human's chat turn lands in one chat session per
    /// counterparty — same key reuses the session, another counterparty gets
    /// its own (find-or-create, no mapping table).
    #[tokio::test]
    async fn d22_chat_turn_keeps_one_session_per_counterparty() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "chat");
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("在的")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let mut turn = mgr
            .start_chat_turn("chat:group:g1".into(), "在吗".into(), None, Default::default())
            .await
            .expect("first chat turn");
        let wait = wait_for_subagent_turn(&mut turn).await;
        let first = mgr.finish_dispatch(turn, wait).await.expect("first done");

        let mut turn = mgr
            .start_chat_turn("chat:group:g1".into(), "那再问一句".into(), None, Default::default())
            .await
            .expect("second chat turn");
        let wait = wait_for_subagent_turn(&mut turn).await;
        let second = mgr.finish_dispatch(turn, wait).await.expect("second done");

        let mut turn = mgr
            .start_chat_turn("chat:private:u9".into(), "私聊".into(), None, Default::default())
            .await
            .expect("third chat turn");
        let wait = wait_for_subagent_turn(&mut turn).await;
        let third = mgr.finish_dispatch(turn, wait).await.expect("third done");

        assert_eq!(first.session_id, second.session_id, "one session per counterparty");
        assert_ne!(first.session_id, third.session_id, "another counterparty, another session");

        // ADR-135 D30 / §9.8 #28: a task-keyed conversation (`conv:task:…`) is
        // its own transcript — no chat session's log ever absorbs it, so a task
        // execution session can never surface in a chat.
        let mut turn = mgr
            .start_chat_turn("task:p1:T1".into(), "任务指令".into(), None, Default::default())
            .await
            .expect("task-keyed turn");
        let wait = wait_for_subagent_turn(&mut turn).await;
        let task = mgr.finish_dispatch(turn, wait).await.expect("task done");
        assert_ne!(task.session_id, first.session_id, "a task is not a chat session");
        assert_ne!(task.session_id, third.session_id, "a task is not a 1:1 chat either");

        let conversations = work
            .path()
            .join("subagents")
            .join("chat")
            .join("workspace")
            .join("conversations");
        let mut chat_logs = 0;
        for entry in std::fs::read_dir(&conversations).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            if path.file_stem().and_then(|s| s.to_str()) == Some(task.session_id.as_str()) {
                continue;
            }
            chat_logs += 1;
            let log = std::fs::read_to_string(&path).unwrap();
            assert!(
                !log.contains("任务指令"),
                "a task turn leaked into a chat transcript ({}): {log}",
                path.display()
            );
        }
        assert_eq!(chat_logs, 2, "the two chat sessions and only they are chat transcripts");
    }

    /// ADR-138 §7.3 / §10-3: two chat deliveries for the same chat session that
    /// arrive together must each end with **their own** answer.
    ///
    /// `TurnTerminalHub` keeps one waiter per child session, so before the
    /// per-chat-session gate the second turn's `register` stole the first
    /// turn's terminal event: the first fell back to the fingerprint/Idle
    /// guess and the second was handed the first turn's reply.
    #[tokio::test]
    async fn two_concurrent_chat_turns_on_one_session_each_get_their_own_reply() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "chat");
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::new(
                ["答A", "答B", "答C", "答D", "答E", "答F"]
                    .into_iter()
                    .map(|c| acowork_core::providers::mock::MockResponse::Text {
                        content: c.to_string(),
                    })
                    .collect(),
            )),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        let mgr = Arc::new(Mutex::new(mgr));

        // The one helper the dispatch layer uses: gate → turn → wait → finish,
        // with the gate released only after `finish_dispatch` returns.
        async fn one_turn(
            mgr: &Arc<Mutex<SubagentHostManager>>,
            key: &str,
            text: &str,
        ) -> Result<SubagentDispatchOk, String> {
            let _serial = chat_turn_gate(mgr, key).await;
            let mut turn = mgr
                .lock()
                .await
                .start_chat_turn(key.into(), text.into(), None, Default::default())
                .await
                .map_err(|e| format!("{e:?}"))?;
            let wait = wait_for_subagent_turn(&mut turn).await;
            mgr.lock().await.finish_dispatch(turn, wait).await
        }

        let (first, second) = tokio::join!(
            one_turn(&mgr, "chat:group:g1", "在吗"),
            one_turn(&mgr, "chat:group:g1", "那再问一句"),
        );
        let first = first.expect("first turn replied");
        let second = second.expect("second turn replied");
        assert_eq!(
            first.session_id, second.session_id,
            "one chat session per counterparty"
        );
        let body = |content: &str| content.split("

---").next().unwrap_or("").to_string();
        let (first_body, second_body) = (body(&first.content), body(&second.content));
        assert_ne!(
            first_body, second_body,
            "each turn must end with its own reply, both got {first_body:?}"
        );
    }

    /// Regression: child host must share the parent's entire provider plane
    /// (vault / list / fallback / health / compat) — not a piecemeal copy.
    /// Empty vault was 401 "No API-key"; empty list was empty model → 403.
    #[tokio::test]
    async fn child_host_shares_parent_provider_plane_arcs() {
        use acowork_core::protocol::{
            ModelCapabilitiesInfo, ProviderKeyEntry, ProviderListItem, ProviderModelEntry,
            ProtocolType,
        };

        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let prepared =
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
                dir.path(),
                None,
                &SubagentsConfig {
                    enabled: true,
                    ..Default::default()
                },
            );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let parent_provider: Arc<dyn Provider> =
            Arc::new(MockProvider::single_text("from shared plane"));
        let parent_core = AgentCore::new(
            RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            crate::middleware::domain::package::loader::load_manifest(
                &dir.path().join("subagents").join("researcher"),
            )
            .expect("parent manifest"),
            Arc::clone(&parent_provider),
            vec![],
        );
        parent_core.set_provider_list(vec![ProviderListItem {
            id: "custom-qwenai".into(),
            base_url: "https://example.invalid/v1".into(),
            protocol_type: ProtocolType::OpenAI,
            models: vec![ProviderModelEntry {
                id: "deepseek-v4.1-flash-1214".into(),
                capabilities: ModelCapabilitiesInfo {
                    context_window: 128_000,
                    max_output_tokens: 4096,
                    max_input_tokens: None,
                    supports_tool_calling: true,
                    supports_reasoning: None,
                    supports_attachment: None,
                    supports_temperature: None,
                    cost: None,
                    modalities: None,
                    name: None,
                    family: None,
                    knowledge_cutoff: None,
                    default_reasoning_effort: None,
                    thinking_mode: None,
                    reasoning_efforts: None,
                },
                max_output_tokens_limit: 4096,
                protocol_type: None,
                base_url: None,
                protocol_probe: None,
            }],
            custom: true,
        }]);
        {
            let mut vault = parent_core.provider_key_vault.write().unwrap();
            vault.insert(
                "custom-qwenai".into(),
                vec![ProviderKeyEntry {
                    provider_id: "custom-qwenai".into(),
                    account_id: "acct-1".into(),
                    api_key: "secret-key-must-reach-child".into(),
                }],
            );
        }
        *parent_core.default_fallback_models.write().unwrap() =
            vec![("custom-qwenai".into(), "deepseek-v4.1-flash-1214".into())];
        let parent_core = Arc::new(parent_core);

        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::clone(&parent_provider),
            parent_core: Some(Arc::clone(&parent_core)),
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        // ensure_host via Setup MCP reconnect — avoid a full LLM dispatch
        // (shared list would rebuild a real HTTP provider and hang).
        mgr.reconnect_host_mcp("researcher")
            .await
            .expect("ensure_host via reconnect");

        let child = &mgr.hosts.get("researcher").expect("host").core;
        assert!(
            Arc::ptr_eq(&child.provider_key_vault, &parent_core.provider_key_vault),
            "vault Arc must be shared — content copy regresses to 401"
        );
        assert!(
            Arc::ptr_eq(&child.global_provider_list, &parent_core.global_provider_list),
            "provider list Arc must be shared — empty list regresses to blank model"
        );
        assert!(
            Arc::ptr_eq(
                &child.default_fallback_models,
                &parent_core.default_fallback_models
            ),
            "fallback ladder Arc must be shared"
        );
        assert!(
            Arc::ptr_eq(&child.model_health, &parent_core.model_health),
            "model health Arc must be shared"
        );
        assert_eq!(
            child.get_provider_api_key("custom-qwenai").as_deref(),
            Some("secret-key-must-reach-child")
        );
    }

    #[test]
    fn assistant_fingerprint_grew_detects_count_and_id_change() {
        let base = (1usize, "a".to_string());
        assert!(!assistant_fingerprint_grew(&base, &(1, "a".into())));
        assert!(!assistant_fingerprint_grew(&base, &(0, String::new())));
        assert!(assistant_fingerprint_grew(&base, &(2, "b".into())));
        // Same count, different last id (in-place replace of the tail assistant).
        assert!(assistant_fingerprint_grew(&base, &(1, "b".into())));
        // Empty→empty is not growth.
        assert!(!assistant_fingerprint_grew(&(0, String::new()), &(0, String::new())));
        assert!(assistant_fingerprint_grew(&(0, String::new()), &(1, "x".into())));
    }

    /// Spurious Idle→Idle watch wakes (emit_session_state / send_modify) must
    /// not count as turn-complete before the session ever goes active — that
    /// was the chat-host false D12 U7 (reply landed, group log got failure).
    #[tokio::test]
    async fn wait_ignores_idle_notify_before_saw_active() {
        let (tx, mut rx) = tokio::sync::watch::channel(SessionStatus::Idle);
        rx.mark_unchanged();
        // Same-status Idle notify after mark_unchanged — mirrors SessionTask
        // startup emit_session_state while the turn has not started.
        tx.send_modify(|v| *v = SessionStatus::Idle);
        assert!(rx.has_changed().unwrap_or(false));

        let wait = tokio::spawn(async move {
            wait_for_turn_complete(rx, None, Duration::from_secs(2), None).await
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(
            !wait.is_finished(),
            "Idle→Idle notify must not complete the wait before Active"
        );
        let _ = tx.send(SessionStatus::LlmAwaitingFirstChunk);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx.send(SessionStatus::Idle);
        let outcome = wait.await.expect("join");
        assert_eq!(outcome, WaitOutcome::Idle);
    }

    /// D14 C1: parent Pause must not cascade as ParentInterrupted.
    #[tokio::test]
    async fn wait_parent_pause_does_not_cascade() {
        let (tx, rx) = tokio::sync::watch::channel(SessionStatus::LlmAwaitingFirstChunk);
        let parent = CancelHandle::new();
        parent.cancel(CancellationReason::Pause);
        let wait = tokio::spawn(async move {
            wait_for_turn_complete(rx, Some(&parent), Duration::from_secs(2), None).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx.send(SessionStatus::Idle);
        let outcome = wait.await.expect("join");
        assert_eq!(outcome, WaitOutcome::Idle);
    }

    /// D14 C6: child already idle when UserStop races → keep Idle, not interrupted.
    #[tokio::test]
    async fn wait_idle_wins_over_user_stop_race() {
        // Start active so saw_active is true, then drop to idle with cancel set.
        // Biased select prefers cancel; C6 must still adopt Idle.
        let (tx, rx) = tokio::sync::watch::channel(SessionStatus::LlmAwaitingFirstChunk);
        let parent = CancelHandle::new();
        let wait = tokio::spawn({
            let parent = parent.clone();
            async move {
                wait_for_turn_complete(rx, Some(&parent), Duration::from_secs(2), None).await
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        let _ = tx.send(SessionStatus::Idle);
        parent.cancel(CancellationReason::UserStop {
            source: StopSource::Test,
            reason: "race".into(),
        });
        let outcome = wait.await.expect("join");
        assert_eq!(outcome, WaitOutcome::Idle);
    }

    /// D15 Setup: seed child workspace without constructing a host, and
    /// mirror the parent's MCP catalog so Tools/MCP panels are not blank.
    #[test]
    fn ensure_setup_workspace_seeds_tools_and_mirrors_parent_mcp() {
        use crate::middleware::domain::agent::config::{
            load_agent_mcp_config, load_agent_tools_config, save_agent_mcp_config, AgentMcpConfig,
        };
        use acowork_core::protocol::{McpServerConfigDef, McpTransportDef};

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let parent = tempdir().unwrap();
        let parent_mcp = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "pm".into(),
                display_name: None,
                transport: McpTransportDef::Http,
                url: Some("http://127.0.0.1:1".into()),
                command: String::new(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
                gateway_hosted: false,
            }],
            local: Vec::new(),
            active_names: Some(vec!["pm".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(parent.path(), &parent_mcp).unwrap();

        let child_wd = mgr
            .ensure_setup_workspace("researcher", parent.path())
            .expect("seed setup workspace");
        assert!(
            child_wd.join("config").join("agent_tools.json").is_file(),
            "Setup must seed agent_tools.json without ensure_host"
        );
        let tools = load_agent_tools_config(&child_wd)
            .unwrap()
            .expect("tools present");
        assert!(
            !tools.tools.is_empty(),
            "builtin tool list must not be empty after Setup seed"
        );
        assert!(
            !tools.tools.iter().any(|t| t.name == "intent_send"),
            "child Setup must not enable intent_send"
        );

        let child_mcp = load_agent_mcp_config(&child_wd)
            .unwrap()
            .expect("mcp present");
        assert_eq!(
            child_mcp.catalog.len(),
            1,
            "child MCP catalog must mirror parent"
        );
        assert_eq!(child_mcp.catalog[0].name, "pm");
        assert!(
            child_mcp.active_names.is_none() || child_mcp.active_names.as_ref().unwrap().is_empty(),
            "fresh child must not inherit parent's active set"
        );
        assert!(mgr.hosts.is_empty(), "Setup seed must not construct a host");
    }

    /// ADR-135 D19: chat Setup seeds official `memory` once (default-on),
    /// writes recall-on/store-off into `agent_mcp_tools.json`, does not inherit
    /// execute's full MCP catalog, and does not re-activate after the user offs it.
    #[test]
    fn chat_setup_activates_parent_memory_mcp_for_recall() {
        use crate::middleware::domain::agent::bootstrap_autobio::MEMORY_MCP_NAME;
        use crate::middleware::domain::agent::config::{
            load_agent_mcp_config, load_agent_mcp_tools_config, save_agent_mcp_config,
            tool_enabled_in, AgentMcpConfig,
        };
        use acowork_core::protocol::{McpServerConfigDef, McpTransportDef};

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        write_child_pkg(pkg.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );

        fn mcp_entry(name: &str, url: &str) -> McpServerConfigDef {
            McpServerConfigDef {
                name: name.into(),
                display_name: None,
                transport: McpTransportDef::Http,
                url: Some(url.into()),
                command: String::new(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
                gateway_hosted: false,
            }
        }

        let parent = tempdir().unwrap();
        let parent_mcp = AgentMcpConfig {
            catalog: vec![
                mcp_entry(MEMORY_MCP_NAME, "http://127.0.0.1:19876/api/memory/mcp"),
                mcp_entry("pm", "http://127.0.0.1:19876/api/pm/mcp"),
            ],
            local: Vec::new(),
            active_names: Some(vec![MEMORY_MCP_NAME.into(), "pm".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(parent.path(), &parent_mcp).unwrap();

        let chat_wd = mgr
            .ensure_setup_workspace(CHAT_SUBAGENT_NAME, parent.path())
            .expect("chat setup seed");
        let chat_mcp = load_agent_mcp_config(&chat_wd)
            .unwrap()
            .expect("chat mcp");
        assert!(
            chat_mcp
                .catalog
                .iter()
                .any(|c| c.name == MEMORY_MCP_NAME),
            "chat catalog must include parent memory server"
        );
        assert!(
            !chat_mcp.catalog.iter().any(|c| c.name == "pm"),
            "D19: chat must not inherit execute's full MCP catalog; got {:?}",
            chat_mcp.catalog.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        let active = chat_mcp.active_server_names();
        assert!(
            active.iter().any(|n| n == MEMORY_MCP_NAME),
            "D19: chat must default-activate memory; got {active:?}"
        );
        assert!(
            chat_mcp
                .auto_activated
                .iter()
                .any(|n| n == MEMORY_MCP_NAME),
            "memory must be marked auto_activated so a later off sticks"
        );

        let tools = load_agent_mcp_tools_config(&chat_wd)
            .unwrap()
            .expect("chat mcp tools");
        let rows = tools
            .servers
            .get(MEMORY_MCP_NAME)
            .expect("memory tool rows seeded");
        assert_eq!(
            tool_enabled_in(rows, "memory_recall"),
            Some(true),
            "default: memory_recall on"
        );
        assert_eq!(
            tool_enabled_in(rows, "memory_store"),
            Some(false),
            "default: memory_store off"
        );

        // User turns the server off — a second seed must not force it back on.
        let mut off = chat_mcp.clone();
        off.active_names = Some(vec![]);
        save_agent_mcp_config(&chat_wd, &off).unwrap();
        mgr.ensure_setup_workspace(CHAT_SUBAGENT_NAME, parent.path())
            .expect("second seed");
        let after = load_agent_mcp_config(&chat_wd).unwrap().unwrap();
        assert!(
            after.active_server_names().is_empty(),
            "user-off memory must stay off after re-seed; got {:?}",
            after.active_server_names()
        );

        let worker_wd = mgr
            .ensure_setup_workspace("researcher", parent.path())
            .expect("worker setup seed");
        let worker_mcp = load_agent_mcp_config(&worker_wd)
            .unwrap()
            .expect("worker mcp");
        assert!(
            worker_mcp.active_names.is_none()
                || !worker_mcp
                    .active_server_names()
                    .iter()
                    .any(|n| n == MEMORY_MCP_NAME),
            "worker must not auto-activate memory; got {:?}",
            worker_mcp.active_names
        );
        assert!(
            worker_mcp.catalog.iter().any(|c| c.name == "pm"),
            "worker still mirrors the parent catalog"
        );
    }

    /// ADR-135 settle wire: after a chat turn replies, `append_chat_answer`
    /// must POST a **fresh** `meta.message_id` with `in_reply_to` = the human
    /// row. Reusing the human id is a silent store dedup (production hang).
    #[tokio::test]
    async fn chat_answer_append_posts_fresh_message_id_to_gateway() {
        use crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection;

        const INSTANCE: &str = "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c2a";
        const GROUP: &str = "group-settle-1";
        const HUMAN: &str = "892dedf3-38f8-4168-878e-8bdcc144c1f3";

        let seen: Arc<std::sync::Mutex<Vec<serde_json::Value>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/intents/chat-append",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(body);
                    axum::Json(serde_json::json!({ "ok": true }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &cfg,
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("Hello!")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: INSTANCE.into(),
                work_dir: work.path().to_string_lossy().into(),
                gateway_http_base: Some(gateway_base),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: INSTANCE.into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let coords = ChatLogProjection {
            chat_session_id: GROUP.into(),
            to: "human-1".into(),
            chat_row_id: HUMAN.into(),
            ..Default::default()
        };
        let mut turn = mgr
            .start_chat_turn(
                "chat:group:settle".into(),
                "hi".into(),
                None,
                coords,
            )
            .await
            .expect("chat turn");
        let chat_sid = turn.session_id.clone();
        let wait = wait_for_subagent_turn(&mut turn).await;
        let reply = match &wait {
            SubagentTurnResult::Replied { content } => content.clone(),
            other => panic!("expected reply: {other:?}"),
        };
        mgr.finish_dispatch(turn, wait).await.expect("finish");

        let answer_id = Uuid::new_v4().to_string();
        assert_ne!(answer_id, HUMAN);
        mgr.append_chat_answer(
            GROUP,
            "human-1",
            &reply,
            &answer_id,
            HUMAN,
            &chat_sid,
        )
        .await
        .expect("append");

        let posts = seen.lock().unwrap();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(posts[0]["meta"]["message_id"].as_str(), Some(answer_id.as_str()));
        assert_eq!(posts[0]["meta"]["in_reply_to"].as_str(), Some(HUMAN));
        assert_eq!(posts[0]["kind"].as_str(), Some("agent_message"));
    }

    /// Chat host must stamp the session from **child** `agent_config.json`,
    /// not from whatever the parent provider plane / list order would pick.
    #[tokio::test]
    async fn chat_turn_seeds_model_from_child_agent_config_not_provider_list_order() {
        use crate::middleware::domain::agent::config::{save_agent_config, AgentConfig};

        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            // Parent plane would prefer this mock model if Chat inherited it.
            provider: Arc::new(MockProvider::single_text("ok")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c2b".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c2b".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let child_wd = mgr
            .ensure_setup_workspace(CHAT_SUBAGENT_NAME, work.path())
            .expect("chat setup workspace");
        save_agent_config(
            &child_wd,
            &AgentConfig {
                default_model: Some("deepseek-v4.1-flash-1214".into()),
                default_provider: Some("custom-qwenai".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let mut turn = mgr
            .start_chat_turn(
                "chat:private:u-model".into(),
                "hi".into(),
                None,
                Default::default(),
            )
            .await
            .expect("chat turn");
        let sid = turn.session_id.clone();
        let (model, provider) = {
            let host = mgr.hosts.get(CHAT_SUBAGENT_NAME).expect("chat host");
            let sm = host.sessions.lock().await;
            let handle = sm.get_session(&sid).expect("session");
            let conv = handle.conversation.as_ref().expect("conversation");
            (conv.model(), conv.provider())
        };
        let wait = wait_for_subagent_turn(&mut turn).await;
        let _ = mgr.finish_dispatch(turn, wait).await;

        assert_eq!(
            model.as_deref(),
            Some("deepseek-v4.1-flash-1214"),
            "chat session must use child agent_config model, got {model:?}"
        );
        assert_eq!(
            provider.as_deref(),
            Some("custom-qwenai"),
            "chat session must use child agent_config provider, got {provider:?}"
        );
    }

    /// D22 + D13: after a worker host reclaim, the same `conversation_id`
    /// must resume the same on-disk session (not mint a second jsonl).
    #[tokio::test]
    async fn d22_after_idle_reclaim_same_counterparty_resumes_same_conversation_file() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                host_idle_secs: Some(0),
                max_live_hosts: Some(3),
            },
            "round-one",
        );
        let conv = "research:topic-a".to_string();
        let first = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({}),
                conversation_id: Some(conv.clone()),
                parent_session_id: None,
            })
            .await
            .expect("first");
        assert!(!mgr.has_live_host("researcher"), "idle_secs=0 reclaims");

        let second = mgr
            .dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({}),
                conversation_id: Some(conv),
                parent_session_id: None,
            })
            .await
            .expect("second after reclaim");
        assert_eq!(
            first.session_id, second.session_id,
            "same conversation_id must resume the same session after reclaim"
        );
        let jsonl = work
            .path()
            .join("subagents")
            .join("researcher")
            .join("workspace")
            .join("conversations")
            .join(format!("{}.jsonl", first.session_id));
        assert!(
            jsonl.is_file(),
            "conversation file must survive reclaim: {}",
            jsonl.display()
        );
    }

    /// ADR-135 D3 / §7 #1: a child host never gets MQTT/HTTP identity — it is
    /// not a Gateway `/api/agents` entry.
    #[tokio::test]
    async fn d3_child_host_has_no_mqtt_or_http_identity() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let mut mgr = boot_mgr(
            dir.path(),
            work.path(),
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
            "ok",
        );
        mgr.ensure_host("researcher").await.expect("host");
        let host = mgr.hosts.get("researcher").expect("live");
        let cfg = host.core.config();
        assert!(
            cfg.mqtt_port.is_none() && cfg.http_port.is_none(),
            "D3: child must not bind MQTT/HTTP (would appear as /api/agents)"
        );
        assert_ne!(
            cfg.agent_instance_id,
            "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d",
            "D3: child uses a synthetic instance id, never the parent's"
        );
        assert!(
            cfg.http_advertise_endpoint.is_none(),
            "D3: child must not advertise an HTTP endpoint"
        );
    }

    /// ADR-135 D9 / §7 #3: child cannot gain a permission path the parent lacks.
    #[tokio::test]
    async fn d9_child_shell_is_dropped_when_parent_has_no_shell() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mut mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("ok")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            // Parent has Network only — child's Shell in the package is dropped.
            parent_permissions: vec![Permission::Network(None)],
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c1d".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });
        mgr.ensure_host("researcher").await.expect("host");
        let host = mgr.hosts.get("researcher").expect("live");
        let perms = &host.core.manifest().permissions;
        assert!(
            !perms.iter().any(|p| matches!(p, Permission::Shell)),
            "§7 #3: child Shell permission must be dropped when parent lacks it; got {perms:?}"
        );
    }

    /// ADR-135 D22 §9.8 #20: same inbound message_id twice → one chat-session row.
    #[tokio::test]
    async fn d22_same_inbound_message_id_is_idempotent_on_chat_session() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), CHAT_SUBAGENT_NAME);
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
            None,
            &cfg,
        );
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let work = tempdir().unwrap();
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text("pong")),
            parent_core: None,
            parent_config: RuntimeConfig {
                agent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c2c".into(),
                work_dir: work.path().to_string_lossy().into(),
                ..RuntimeConfig::default()
            },
            parent_permissions: parent_manifest_perms(),
            parent_instance_id: "6d3f0c2a-9b1e-4c7a-a5d8-2e4f6b8a0c2c".into(),
            parent_work_dir: work.path().to_path_buf(),
            parent_sessions: slot,
            parent_chunk_tx: None,
            parent_resolver: None,
            identity_context: None,
            session_snapshots: None,
            session_configs: None,
        });

        let human = "human-row-idempotent-1";
        let coords = crate::middleware::domain::tools::builtin::intent_send::ChatLogProjection {
            chat_session_id: "group-1".into(),
            to: "u1".into(),
            chat_row_id: human.into(),
            ..Default::default()
        };
        let mut first = mgr
            .start_chat_turn(
                "chat:group:group-1".into(),
                "hi".into(),
                None,
                coords.clone(),
            )
            .await
            .expect("first turn");
        let sid = first.session_id.clone();
        let wait = wait_for_subagent_turn(&mut first).await;
        let _ = mgr.finish_dispatch(first, wait).await;

        let path = mgr
            .session_messages_path(CHAT_SUBAGENT_NAME, &sid)
            .await
            .expect("jsonl");
        let before = std::fs::read_to_string(&path).unwrap();
        let user_rows_before = before
            .lines()
            .filter(|l| l.contains(&format!(r#""id":"{human}""#)) || l.contains(&format!(r#""id": "{human}""#)))
            .count();
        assert_eq!(user_rows_before, 1, "first inbound must land once:\n{before}");

        let second = mgr
            .start_chat_turn(
                "chat:group:group-1".into(),
                "hi again (redelivery)".into(),
                None,
                coords,
            )
            .await;
        assert_eq!(
            second.err(),
            Some(ChatTurnError::AlreadySeen),
            "redelivery of the same human row must not start a second turn"
        );
        let after = std::fs::read_to_string(&path).unwrap();
        let user_rows_after = after
            .lines()
            .filter(|l| l.contains(&format!(r#""id":"{human}""#)) || l.contains(&format!(r#""id": "{human}""#)))
            .count();
        assert_eq!(
            user_rows_after, 1,
            "chat session must keep a single inbound for the same message_id:\n{after}"
        );
    }

    /// D9/D15 + §7 item 13: the child owns its `agent_config.json` — the first
    /// materialization copies the parent's knobs once; a later seed keeps the
    /// child's own edits and never fills in fields from the parent.
    #[test]
    fn agent_config_inherits_parent_once_only() {
        use crate::middleware::domain::agent::config::{
            load_agent_config, save_agent_config, AgentConfig,
        };

        let pkg = tempdir().unwrap();
        write_child_pkg(pkg.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            None,
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let parent = tempdir().unwrap();
        save_agent_config(
            parent.path(),
            &AgentConfig {
                default_model: Some("MiniMax-M4".into()),
                default_provider: Some("custom-minimax".into()),
                temperature: Some(0.2),
                session_language: Some("zh-CN".into()),
                ..Default::default()
            },
        )
        .unwrap();

        let child_wd = mgr
            .ensure_setup_workspace("researcher", parent.path())
            .expect("ensure_setup_workspace first call failed");
        assert!(
            child_wd
                .to_string_lossy()
                .replace('\\', "/")
                .ends_with("/subagents/researcher/workspace"),
            "D9/§7 #13: child work_dir layout, got {}",
            child_wd.display()
        );
        let first = load_agent_config(&child_wd).unwrap().expect("seeded");
        assert_eq!(first.default_model.as_deref(), Some("MiniMax-M4"));
        assert_eq!(first.default_provider.as_deref(), Some("custom-minimax"));
        assert_eq!(first.temperature, Some(0.2));
        assert_eq!(first.session_language.as_deref(), Some("zh-CN"));

        // Child Setup edit — must survive a second seed pass.
        save_agent_config(
            &child_wd,
            &AgentConfig {
                default_model: Some("child-picked-model".into()),
                default_provider: Some("child-provider".into()),
                temperature: Some(0.9),
                session_language: Some("ja-JP".into()),
                ..Default::default()
            },
        )
        .unwrap();
        // Parent changes too — must not leak into the child on re-seed, not
        // even into the fields the child has left unset (max_output_tokens).
        save_agent_config(
            parent.path(),
            &AgentConfig {
                default_model: Some("parent-changed".into()),
                session_language: Some("en-US".into()),
                max_output_tokens: Some(4321),
                ..Default::default()
            },
        )
        .unwrap();

        let second_wd = mgr
            .ensure_setup_workspace("researcher", parent.path())
            .expect("ensure_setup_workspace second call failed");
        assert_eq!(second_wd, child_wd, "child work_dir must be stable");
        let second = load_agent_config(&child_wd).unwrap().expect("kept");
        assert_eq!(
            second.default_model.as_deref(),
            Some("child-picked-model"),
            "second seed must not overwrite child agent_config"
        );
        assert_eq!(second.temperature, Some(0.9));
        assert_eq!(second.session_language.as_deref(), Some("ja-JP"));
        assert_eq!(
            second.max_output_tokens, None,
            "second seed must not fill in fields the child left unset"
        );
    }

    #[tokio::test]
    async fn setup_package_dir_seeded_chat_lists_adr135_prompt() {
        use crate::middleware::domain::package::subagents::{
            seed_default_chat_agent, DEFAULT_CHAT_AGENT_PROMPT,
        };
        use crate::middleware::domain::workspace::workspace_query_impl::RuntimeWorkspaceQueryService;
        use crate::service::workspace_query::{ListTreeParams, ReadFileParams};
        use crate::service::WorkspaceQueryService;

        let pkg = tempdir().unwrap();
        let work = tempdir().unwrap();
        assert!(seed_default_chat_agent(pkg.path(), work.path()).unwrap());

        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            pkg.path(),
            Some(work.path()),
            &SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let mgr = SubagentHostManager::from_prepared(
            &prepared,
            SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );

        let target = mgr
            .setup_prompt_target("chat")
            .expect("seeded chat definition root");
        let package_dir = target.package_dir.clone();
        assert_eq!(
            package_dir,
            work.path().join("subagents").join("chat"),
            "Setup Prompts must resolve the seeded definition dir, not …/workspace/"
        );
        assert_eq!(target.origin, SubagentOrigin::Instance);
        assert_eq!(
            mgr.setup_prompt_target("missing").unwrap_err(),
            SetupTargetError::Unknown("missing".to_string()),
            "unknown subagent must 404 at the HTTP boundary"
        );

        let svc = RuntimeWorkspaceQueryService::new_with_package_dir(
            work.path().to_path_buf(),
            "test-agent".into(),
            package_dir.clone(),
        );
        let prompts = svc
            .list_tree(&ListTreeParams {
                workspace_id: Some("__agent_package__".into()),
                path: Some("prompts".into()),
                subagent: Some("chat".into()),
            })
            .await
            .expect("list prompts/");
        assert!(
            prompts.entries.iter().any(|e| e.name == "system.md"),
            "child package tree must expose prompts/system.md: {:?}",
            prompts.entries
        );
        let file = svc
            .read_file(&ReadFileParams {
                workspace_id: Some("__agent_package__".into()),
                path: "prompts/system.md".into(),
            })
            .await
            .expect("read system.md");
        assert!(
            file.content.starts_with("# You are this bot's chat agent"),
            "seeded chat prompt must be ADR-135 default, got prefix {:?}",
            file.content.chars().take(60).collect::<String>()
        );
        assert_eq!(file.content, DEFAULT_CHAT_AGENT_PROMPT);
    }
}
