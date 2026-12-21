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
use crate::middleware::domain::agent::intent_turn::{
    render_intent_display, render_intent_message, TurnSurface,
};
use crate::middleware::domain::agent::loop_::{ChunkEvent, SessionChunkEvent};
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
    normalize_subagent_name, PreparedSubagents, SubagentEntry, SubagentLoadError,
};
use crate::middleware::domain::tools::builtin;
use crate::middleware::domain::tools::builtin::intent_send::IntentSendConfig;
use crate::middleware::domain::tools::registry::ToolRegistry;
use crate::middleware::domain::tools::workspace_resolver::WorkspaceResolver;
use crate::model::config::RuntimeConfig;
use crate::service::parent_session::ParentSessionWiring;

/// Soft ceiling for one in-process subagent turn (ADR-135 sync wait).
pub const SUBAGENT_TURN_TIMEOUT: Duration = Duration::from_secs(600);

/// ADR-135 D19: max UTF-8 bytes of serialized inbound `params` (reject over).
pub const SUBAGENT_PARAMS_MAX_BYTES: usize = 4 * 1024;

/// ADR-135 D19: max UTF-8 bytes of the child reply body returned to the primary
/// (truncate over, before the in-process envelope).
pub const SUBAGENT_REPLY_MAX_BYTES: usize = 8 * 1024;

/// Reject oversized specialist briefs (ADR-135 D19).
pub fn check_subagent_params_size(params: &serde_json::Value) -> Result<(), String> {
    let encoded = serde_json::to_string(params).unwrap_or_else(|_| params.to_string());
    let n = encoded.len();
    if n > SUBAGENT_PARAMS_MAX_BYTES {
        return Err(format!(
            "subagent brief params are {n} bytes (limit {SUBAGENT_PARAMS_MAX_BYTES}). \
             Keep one goal and a few paths, or split into another subagent_send (ADR-135 D19)."
        ));
    }
    Ok(())
}

/// Truncate an oversized child reply for the primary tool result (ADR-135 D19).
pub fn truncate_subagent_reply(reply: &str) -> String {
    if reply.len() <= SUBAGENT_REPLY_MAX_BYTES {
        return reply.to_string();
    }
    let mut end = SUBAGENT_REPLY_MAX_BYTES;
    while end > 0 && !reply.is_char_boundary(end) {
        end -= 1;
    }
    let kept = &reply[..end];
    let dropped = reply.len().saturating_sub(end);
    format!("{kept}\n…[truncated {dropped} chars]")
}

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
    /// Window onto the parent agent's live session table (D14 / D17 / D18).
    ///
    /// A port, not the HTTP adapter's slot: this module is domain code and the
    /// slot is an adapter type (ADR-133). The concrete implementation is wired
    /// at the composition root.
    pub parent_sessions: Arc<dyn crate::service::ParentSessionPort>,
    /// Parent MQTT chunk plane (ADR-135 D12 U4). Child card events are
    /// rewritten onto the parent exec `session_id` and sent here.
    pub parent_chunk_tx: Option<mpsc::Sender<SessionChunkEvent>>,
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
    /// Parent-session port — used to emit parent-session `ContextUsage`
    /// after child LLM calls update the shared bot-wide token counters.
    parent_sessions: std::sync::Mutex<Option<Arc<dyn crate::service::ParentSessionPort>>>,
    /// child_session_id → live bindings (one per in-flight dispatch)
    projections: std::sync::Mutex<HashMap<String, ChildProjection>>,
    /// request_id → child route
    pending: Mutex<HashMap<String, PendingCard>>,
}

/// One live child→parent binding (ADR-135 D12 U4).
#[derive(Clone)]
struct ChildProjection {
    parent_session_id: String,
    subagent_name: String,
    /// In-flight dispatches holding this binding. Two concurrent
    /// `intent_send` calls can resolve to the same child session; each holds
    /// its own reference, so the first to finish cannot unbind a live sibling.
    turns: u32,
}

impl SubagentCardRouter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            parent_chunk_tx: std::sync::Mutex::new(None),
            parent_sessions: std::sync::Mutex::new(None),
            projections: std::sync::Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
        })
    }

    fn set_parent_chunk_tx(&self, tx: Option<mpsc::Sender<SessionChunkEvent>>) {
        *self
            .parent_chunk_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = tx;
    }

    fn set_parent_sessions(&self, sessions: Arc<dyn crate::service::ParentSessionPort>) {
        *self
            .parent_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(sessions);
    }

    /// Bind one in-flight turn onto the child session (refcounted).
    ///
    /// Std mutex so [`ProjectionGuard`] can release the binding from `Drop`:
    /// a cancelled `intent_send` future never reaches `finish_dispatch`, and
    /// an awaited unbind would leave a phantom `live_status = running` entry.
    fn bind_projection(&self, child_sid: &str, parent_sid: &str, name: &str) {
        let mut map = self
            .projections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry(child_sid.to_string())
            .or_insert_with(|| ChildProjection {
                parent_session_id: parent_sid.to_string(),
                subagent_name: name.to_string(),
                turns: 0,
            });
        entry.parent_session_id = parent_sid.to_string();
        entry.subagent_name = name.to_string();
        entry.turns = entry.turns.saturating_add(1);
    }

    /// Release one turn's binding; the entry goes when the last refcount does.
    fn unbind_projection(&self, child_sid: &str) {
        let mut map = self
            .projections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = map.get_mut(child_sid) else {
            return;
        };
        entry.turns = entry.turns.saturating_sub(1);
        if entry.turns == 0 {
            map.remove(child_sid);
        }
    }

    /// Drop every projected card write-back slot for one child session.
    async fn clear_pending_for(&self, child_sid: &str) {
        self.pending
            .lock()
            .await
            .retain(|_, p| p.child_session_id != child_sid);
    }

    /// In-flight child turns bound to a parent exec session (D12 U1/U6).
    ///
    /// Bound at `start_dispatch` and released when the turn ends (normally in
    /// `finish_dispatch`, on drop otherwise), so Desktop can pin a capsule /
    /// open the live readonly view before the sync `intent_send` tool result
    /// lands.
    fn list_for_parent(&self, parent_sid: &str) -> Vec<(String, String)> {
        let parent = parent_sid.trim();
        if parent.is_empty() {
            return Vec::new();
        }
        let map = self
            .projections
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<(String, String)> = map
            .iter()
            .filter(|(_, p)| p.parent_session_id == parent)
            .map(|(child_sid, p)| (p.subagent_name.clone(), child_sid.clone()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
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
        let (parent_sid, subagent_name) = {
            let map = self
                .projections
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match map.get(&child_sid) {
                Some(p) => (p.parent_session_id.clone(), p.subagent_name.clone()),
                None => return,
            }
        };

        match evt.event {
            event @ (ChunkEvent::ToolApprovalNeeded { .. } | ChunkEvent::AskQuestion { .. }) => {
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
            ChunkEvent::ContextUsage(_) => {
                // Child LLM usage already advanced the shared bot-wide
                // counters (share_provider_plane_from). Push a parent-session
                // ContextUsage so Desktop's agent_total_* invalidation
                // refetches token-stats while the parent turn is still
                // blocked on intent_send. Session bars stay parent numbers.
                //
                // The port's contract is "never wait on the parent": this is
                // the child's chunk path, and the parent's session mutex is
                // held by the very turn that is waiting on this one.
                let port = self
                    .parent_sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(port) = port {
                    port.refresh_context_usage(&parent_sid).await;
                }
            }
            _ => {}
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

/// In-flight child turn — wait **outside** the host-manager mutex (D12 U4).
pub struct SubagentTurnWait {
    name: String,
    sessions: Arc<Mutex<SessionManager>>,
    session_id: String,
    conversation_id: String,
    /// Assistant-message fingerprint before deliver — detects completion when
    /// status never appears Active (mock / coalesced watch).
    baseline_assistant_fp: (usize, String),
    status_rx: tokio::sync::watch::Receiver<SessionStatus>,
    child_cancel: Option<CancelHandle>,
    parent_cancel: Option<CancelHandle>,
    card_router: Arc<SubagentCardRouter>,
    /// Releases this turn's child→parent projection when the turn ends —
    /// including when the `intent_send` future is dropped mid-flight (parent
    /// cancel / panic), where `finish_dispatch` never runs (D12 U4).
    projection: Option<ProjectionGuard>,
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
                    // Done normally precedes Idle; give the chunk bridge a
                    // short grace so we do not mis-report Incomplete.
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
    // ADR-035 D9.2 truncates live tool_result to the first 5 lines for the
    // Desktop transcript. Put the envelope on line 1 so session_id survives
    // truncation (UI capsule open needs it). Full body remains for the model
    // (JSONL is never truncated) up to the D19 reply budget.
    // One-shot: no "pass conversation_id for a follow-up" hint — each
    // specialist dispatch is atomic (fresh session, ends when Done).
    let reply = truncate_subagent_reply(reply);
    format!(
        "Subagent '{name}' (delivery: in-process, session_id: {session_id}, \
         conversation_id: {conversation_id})\n\n{reply}\n\n---\nSubagent '{name}' \
         (delivery: in-process, session_id: {session_id}, conversation_id: {conversation_id})."
    )
}

/// Pull subagent session ids out of an in-process tool result / error body
/// for JSONL metadata (survives ADR-035 5-line truncation on MQTT).
pub fn subagent_result_meta(tool_name: &str, content: &str) -> Option<serde_json::Value> {
    // Current tool name is `subagent_send`; accept legacy `intent_send`
    // envelopes so historical JSONL still stamps capsule metadata.
    if tool_name != "subagent_send" && tool_name != "intent_send" {
        return None;
    }
    if let Some((name, sid, cid)) = parse_in_process_envelope(content) {
        let mut m = serde_json::json!({
            "subagent_name": name,
            "subagent_session_id": sid,
            "delivery": "in-process",
        });
        if let Some(cid) = cid {
            m["subagent_conversation_id"] = serde_json::json!(cid);
        }
        return Some(m);
    }
    if let Some((name, sid, cid)) = parse_in_process_failed(content) {
        let mut m = serde_json::json!({
            "subagent_name": name,
            "subagent_session_id": sid,
            "delivery": "in-process",
            "failed": true,
        });
        if let Some(cid) = cid {
            m["subagent_conversation_id"] = serde_json::json!(cid);
        }
        return Some(m);
    }
    None
}

fn parse_in_process_envelope(content: &str) -> Option<(String, String, Option<String>)> {
    // `Subagent 'name' (delivery: in-process, session_id: SID, conversation_id: CID)`
    //
    // LINE 1 ONLY, and only at its start: the envelope is written there by
    // [`format_in_process_tool_result`]. A child reply that *quotes* an
    // envelope further down its own body must not stamp the parent's row with
    // a foreign subagent name / session id.
    let line = content.lines().next()?.trim();
    let rest = line.strip_prefix("Subagent '")?;
    let name_end = rest.find('\'')?;
    let name = rest[..name_end].to_string();
    let rest = &rest[name_end..];
    if !rest.contains("delivery: in-process") {
        return None;
    }
    let sid = extract_labeled_id(rest, "session_id: ")?;
    let cid = extract_labeled_id(rest, "conversation_id: ");
    Some((name, sid, cid))
}

fn parse_in_process_failed(content: &str) -> Option<(String, String, Option<String>)> {
    // `subagent 'name' failed (session_id: SID, conversation_id: CID): …`
    //
    // Line 1 only, and only at its start: `finish_dispatch` writes the failure
    // as one string, while a *reply* body is megabyte-class — lowercasing all
    // of it (twice) was a copy storm on the tool-result path and let a quoted
    // envelope inside a reply stamp the row with a foreign session id.
    let line = content.lines().next()?.trim();
    let marker = "subagent '";
    let head = line.get(..marker.len())?;
    if !head.eq_ignore_ascii_case(marker) {
        return None;
    }
    let rest = &line[marker.len()..];
    let name_end = rest.find('\'')?;
    let name = rest[..name_end].to_string();
    let after = rest[name_end..].strip_prefix('\'')?.trim_start();
    // `failed` immediately follows the quoted name in the generated string;
    // accept any case there and nowhere later in the line.
    if !after
        .get(..6)
        .is_some_and(|h| h.eq_ignore_ascii_case("failed"))
    {
        return None;
    }
    let sid = extract_labeled_id(after, "session_id: ")?;
    let cid = extract_labeled_id(after, "conversation_id: ");
    Some((name, sid, cid))
}

fn extract_labeled_id(haystack: &str, label: &str) -> Option<String> {
    let i = haystack.find(label)?;
    let start = i + label.len();
    let end = haystack[start..]
        .find(|c: char| c == ',' || c == ')' || c.is_whitespace())
        .map(|n| start + n)
        .unwrap_or(haystack.len());
    let id = haystack[start..end].trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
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
        }
    }

    /// Shared D12 U4 router — also mirrored on `HttpState` so approval
    /// write-back never waits on the host-manager mutex.
    pub fn card_router(&self) -> Arc<SubagentCardRouter> {
        Arc::clone(&self.card_router)
    }

    /// Live/persisted status snapshot for a child session (ADR-135 Status panel).
    ///
    /// Prefers the live host's `SessionHandle` snapshot + conversation; falls
    /// back to rebuilding `context_usage` from on-disk session meta when the
    /// host was reclaimed (D13) but the workspace still exists.
    pub async fn session_status_snapshot(
        &self,
        name: &str,
        session_id: &str,
    ) -> Option<serde_json::Value> {
        let name = normalize_subagent_name(name).ok()?;
        if let Some(host) = self.hosts.get(&name) {
            let sm = host.sessions.lock().await;
            if let Some(handle) = sm.get_session(session_id) {
                let status = handle.status();
                let snap = handle.snapshot();
                let core = sm.core();
                // Prefer a fresh ADR-074 resolve off the live core so a Setup
                // context_window edit (hot-applied onto the host) shows up
                // immediately — the retained snap may still carry the model
                // window from before the override landed.
                let context_usage = handle
                    .conversation
                    .as_ref()
                    .and_then(|conv| {
                        crate::middleware::domain::agent::context::build_persisted_ctx_usage(
                            core.as_ref(),
                            conv,
                        )
                    })
                    .and_then(|ctx| serde_json::to_value(ctx).ok())
                    .or_else(|| {
                        snap.context_usage
                            .as_ref()
                            .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                    });
                let (model, provider, temperature) = handle
                    .conversation
                    .as_ref()
                    .map(|c| (c.model(), c.provider(), c.temperature()))
                    .unwrap_or((None, None, None));
                return Some(serde_json::json!({
                    "name": name,
                    "session_id": session_id,
                    "session_status": status,
                    "context_usage": context_usage,
                    "model": model,
                    "provider": provider,
                    "temperature": temperature,
                    "readonly": true,
                }));
            }
        }

        // Disk fallback after reclaim — meta only, no live status.
        // ADR-074: must resolve the effective window (session → agent_config →
        // manifest → DEFAULT → min(model)). Passing `None` as the cap made
        // Status show the model's full window (e.g. 1.00M) even when Setup
        // had set a 232K bot-level cap on the child workspace.
        let parent = self.shares.as_ref()?.parent_work_dir.clone();
        let parent_core = self.shares.as_ref()?.parent_core.clone();
        let work_dir = crate::middleware::domain::package::subagents::subagent_workspace_dir(
            &parent, &name,
        );
        let conv_dir = work_dir.join("conversations");
        let meta =
            crate::middleware::domain::conversation::read_session_meta(&conv_dir, session_id).ok()?;
        let context_usage = parent_core.as_ref().and_then(|core| {
            let model = meta.model.clone().unwrap_or_else(|| "unknown".to_string());
            let provider = meta.provider.clone();
            let caps = core.model_caps(&model, provider.as_deref())?;
            let tokens = meta.tokens.as_ref()?;
            let max_output = core.max_output_tokens_limit(&model, provider.as_deref());
            let agent_override = crate::middleware::domain::agent::config::load_agent_config(&work_dir)
                .ok()
                .flatten()
                .and_then(|c| c.context_window);
            let manifest_window = self.registry.get(&name).and_then(|entry| {
                load_manifest(&entry.package_dir)
                    .ok()
                    .and_then(|m| m.config_defaults().context_window)
            });
            let resolved =
                crate::middleware::domain::agent::session_config::resolve_effective_context_window(
                    meta.context_window,
                    agent_override,
                    manifest_window,
                    Some(&caps),
                );
            let mut ctx = crate::middleware::domain::agent::context::build_context_usage_from_persisted(
                &caps,
                tokens.last_input,
                tokens.last_output,
                max_output,
                Some(resolved),
                Some(tokens),
                meta.llm_call_counter,
                None,
            );
            crate::middleware::domain::agent::context::patch_agent_totals(
                &mut ctx,
                core.agent_token_totals(),
            );
            serde_json::to_value(ctx).ok()
        });
        Some(serde_json::json!({
            "name": name,
            "session_id": session_id,
            "session_status": SessionStatus::Idle,
            "context_usage": context_usage,
            "model": meta.model,
            "provider": meta.provider,
            "temperature": meta.temperature,
            "readonly": true,
        }))
    }

    /// In-flight `subagent:` turns under a parent exec session — name +
    /// child session id, available from deliver until the sync tool returns.
    pub async fn in_flight_for_parent(&self, parent_session_id: &str) -> Vec<serde_json::Value> {
        self.card_router
            .list_for_parent(parent_session_id)
            .into_iter()
            .map(|(name, session_id)| {
                serde_json::json!({
                    "name": name,
                    "session_id": session_id,
                    "parent_session_id": parent_session_id,
                    "live_status": "running",
                })
            })
            .collect()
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

    /// Whether `<name>` is in the dual-source registry (ADR-135 D15 Setup guard).
    pub fn catalog_has(&self, name: &str) -> bool {
        self.registry.contains_key(name)
    }

    /// ADR-135 D15: definition root for Setup Prompts/Skills (`package` or
    /// `instance` origin). Unknown / invalid names → `Err`.
    pub fn package_dir_for(&self, name: &str) -> Result<PathBuf, String> {
        let name = normalize_subagent_name(name)?;
        self.registry
            .get(&name)
            .map(|e| e.package_dir.clone())
            .ok_or_else(|| format!("unknown subagent '{name}'"))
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
    ) -> Result<PathBuf, String> {
        let name = normalize_subagent_name(name)?;
        let entry = self
            .registry
            .get(&name)
            .ok_or_else(|| format!("unknown subagent '{name}'"))?;

        let work_dir = crate::middleware::domain::package::subagents::subagent_workspace_dir(
            parent_work_dir,
            &name,
        );
        std::fs::create_dir_all(work_dir.join("config"))
            .map_err(|e| format!("create subagent setup work_dir: {e}"))?;

        let manifest = load_manifest(&entry.package_dir)
            .map_err(|e| format!("load subagent manifest for Setup seed: {e}"))?;
        let code_names: Vec<String> = acowork_core::tools::BUILTIN_TOOLS
            .iter()
            .map(|t| t.name.to_string())
            .filter(|n| !is_child_forbidden_tool(n))
            .collect();
        let manifest_names: Vec<String> = manifest
            .builtin_tool_names()
            .into_iter()
            .filter(|n| !is_child_forbidden_tool(n))
            .collect();

        seed_child_workspace_configs(
            &work_dir,
            Some(parent_work_dir),
            &code_names,
            &manifest_names,
            &manifest.mcp_servers,
            &manifest,
        )?;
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
        self.card_router
            .set_parent_sessions(Arc::clone(&shares.parent_sessions));
        // Fold historical subagent workspace token totals into the parent
        // atomics once (restart recovery). Live child calls share the same
        // counter Arcs after ensure_host / share_provider_plane_from.
        if let Some(ref core) = shares.parent_core {
            let added = sum_subagent_workspace_token_totals(&shares.parent_work_dir);
            if added != (0, 0, 0, 0) {
                core.add_token_totals(added);
            }
        }
        self.shares = Some(shares);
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

    /// ADR-135 D15: apply a Setup `agent_config` patch onto a live child host.
    ///
    /// Primary agents get this via MQTT `broadcast_runtime_overrides`; child
    /// hosts have no MQTT identity, so the HTTP PUT must stamp the live
    /// [`AgentCore`] here or Status keeps showing the pre-edit window.
    pub async fn apply_runtime_config(
        &mut self,
        name: &str,
        overrides: &crate::middleware::domain::agent::session::session_manager::RuntimeConfigOverrides,
    ) -> bool {
        let Ok(name) = normalize_subagent_name(name) else {
            return false;
        };
        let Some(host) = self.hosts.get_mut(&name) else {
            return false;
        };
        let sessions = Arc::clone(&host.sessions);
        let mut sm = sessions.lock().await;
        sm.apply_runtime_config_override(overrides);
        // `apply_runtime_config_override` may `Arc::make_mut` the core — keep
        // the host's Arc mirror in sync for status / next ensure_host reads.
        host.core = sm.core();
        true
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
        // ADR-135 D19: reject oversized briefs before waking a host.
        check_subagent_params_size(&req.params)?;
        if self.shares.is_none() {
            return Err(
                "Subagent host shares are not installed yet (parent AgentCore not ready)"
                    .into(),
            );
        }

        let _ = self.reclaim_idle().await;
        self.ensure_host(&name).await?;

        let shares = self.shares.as_ref().expect("checked above").clone();
        let parent_cancel = lookup_parent_cancel(&shares, req.parent_session_id.as_deref()).await;
        // Parent exec session's (model, provider, effort, account, workspace)
        // — applied on every dispatch so runtime parent-session switches reach
        // the child (not a one-shot seed at host create).
        let parent_seed =
            lookup_parent_session_seed(&shares, req.parent_session_id.as_deref()).await;

        let sessions = {
            let host = self
                .hosts
                .get(&name)
                .ok_or_else(|| format!("subagent host '{name}' missing after ensure"))?;
            Arc::clone(&host.sessions)
        };

        // Refresh parent project roots onto the live child resolver (PathGuard).
        sync_child_resolver_workspaces(&shares, &sessions).await;
        // Shared identity (language / profile text) — always keep in sync.
        sync_child_identity_from_parent(&shares, &sessions).await;

        let message_id = Uuid::new_v4().to_string();
        let conversation_id = req
            .conversation_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        // ADR-135 D7: reuse `route_intent_session` so follow-ups on the same
        // conversation_id land in the same child session (history preserved).
        let routing_key = crate::middleware::domain::agent::session::intent_routing::routing_key(
            &conversation_id,
            &message_id,
        );

        let (session_id, status_rx, child_cancel, baseline_assistant_fp, terminal_rx) = {
            let mut sm = sessions.lock().await;
            let (sid, opened_new) = sm
                .route_intent_session(
                    &routing_key,
                    parent_seed.as_ref().and_then(parent_session_seed),
                    None,
                    Some(&shares.parent_instance_id),
                    &[],
                )
                .await
                .map_err(|e| format!("failed to open subagent session: {e}"))?;
            // Always re-apply parent per-session settings (new or reused child).
            sync_child_session_from_parent(&mut sm, &sid, parent_seed.as_ref());
            let content = render_intent_message(
                &shares.parent_instance_id,
                &req.action,
                &req.params,
                &message_id,
                &conversation_id,
                "",
                "",
                "request",
                "",
                "",
            );
            // Same human projection agent↔agent intents carry — without it the
            // child transcript paints the machine envelope (`[intent:…] {json}`)
            // instead of the Markdown IntentDisplayBody MessageBubble expects.
            let display = render_intent_display("request", &req.action, &req.params);
            // has_human=false: child sessions are readonly (D12 U3) and have no
            // Chat binding — iteration-limit / provider pauses must abort with a
            // receipt instead of parking on a Continue nobody can send.
            let surface = TurnSurface::new(
                String::new(),
                &message_id,
                &shares.parent_instance_id,
                Some(false),
            );
            let msg = SessionMessage::Intent {
                content,
                message_id: message_id.clone(),
                surface,
                from: shares.parent_instance_id.clone(),
                action: req.action.clone(),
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
        // The binding is released by the guard — on `finish_dispatch` for a
        // turn that completes, on drop for one whose future is cancelled.
        let projection = req
            .parent_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|parent_sid| {
                self.card_router
                    .bind_projection(&session_id, parent_sid, &name);
                ProjectionGuard {
                    router: Arc::clone(&self.card_router),
                    child_session_id: session_id.clone(),
                }
            });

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
            projection,
            terminal_rx: Some(terminal_rx),
            terminal_hub: Arc::clone(&self.terminal_hub),
        })
    }

    /// Finish a turn after [`wait_for_subagent_turn`] (re-acquire host mutex).
    pub async fn finish_dispatch(
        &mut self,
        mut turn: SubagentTurnWait,
        wait: SubagentTurnResult,
    ) -> Result<SubagentDispatchOk, String> {
        // The projection binding is owned by the turn's guard; drop it first
        // thing so the in-flight map never describes a finished turn.
        drop(turn.projection.take());
        turn.card_router.clear_pending_for(&turn.session_id).await;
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

        {
            let mut sm = sessions.lock().await;
            sm.disconnect_mcp_servers().await;
        }
        crate::middleware::domain::tools::mcp::mcp_status::clear_host(Some(name));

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
        while self.hosts.len() >= max {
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

        let mut child_resolver = WorkspaceResolver::new(work_dir.to_string_lossy().as_ref());
        // ADR-135: inherit parent project workspace roots so PathGuardedTool
        // accepts the same paths the parent session can open. Refreshed again
        // on every dispatch (parent may add/rename workspaces at runtime).
        if let Some(parent_res) = lookup_parent_resolver(&shares).await {
            let guard = parent_res.read().unwrap_or_else(|e| e.into_inner());
            child_resolver.merge_parent_workspaces(&guard);
        }
        let resolver = Arc::new(std::sync::RwLock::new(child_resolver));
        let shell_jobs = Arc::new(crate::middleware::domain::tools::shell_jobs::ShellJobManager::new(
            &config.work_dir,
        ));
        // Dummy Gateway config — intent_send / subagent_send are stripped
        // below (ADR-135 D6: only the primary agent may orchestrate).
        let child_intent = IntentSendConfig {
            instance_id: config.agent_instance_id.clone(),
            gateway_host: config
                .gateway_host
                .clone()
                .unwrap_or_else(|| "127.0.0.1".into()),
            node_token: config.mqtt_password.clone().unwrap_or_default(),
        };
        let mut registry = ToolRegistry::new();
        for tool in builtin::all_builtin_tools(
            &resolver,
            config.timeouts.tool_http_timeout_ms,
            config.work_dir.clone(),
            child_intent,
            None, // D6: never register subagent_send on children
            entry.package_dir.clone(),
            builtin::self_evolve::SelfEvolveDeps {
                agent_id: config.agent_instance_id.clone(),
                notifier: None,
                changes: None,
                dispatch: Arc::new(tokio::sync::Mutex::new(None)),
                core_slot: Arc::new(std::sync::RwLock::new(None)),
                subagent_host: None,
            },
            Arc::clone(&shell_jobs),
        ) {
            // D6 / D15 / D12: no intent plane, no memory / rag-memory, no Chat
            // history tool on children (child sessions are not Chat-bound and
            // carry a synthetic instance_id that Gateway chat-history rejects).
            if is_child_forbidden_tool(&tool.name()) {
                continue;
            }
            registry.register(tool);
        }

        let code_names: Vec<String> = registry.all().iter().map(|t| t.name()).collect();
        let manifest_names: Vec<String> = manifest
            .builtin_tool_names()
            .into_iter()
            .filter(|n| !is_child_forbidden_tool(n))
            .collect();

        // D15: seed/merge child workspace config (tools / mcp / agent_config).
        let enabled = seed_child_workspace_configs(
            &work_dir,
            Some(shares.parent_work_dir.as_path()),
            &code_names,
            &manifest_names,
            &manifest.mcp_servers,
            &manifest,
        )?;
        let active_tools = registry.activate(&manifest, &resolver, 60, &enabled);

        let system_prompt = build_system_prompt(&entry.package_dir)
            .map_err(|e| format!("build subagent system prompt: {e}"))?;

        let mut core = AgentCore::new(
            config.clone(),
            manifest,
            Arc::clone(&shares.provider),
            active_tools,
        );
        // Adopt the full parent provider plane (vault + list + fallback +
        // compat + health) — same Arcs the primary sessions use. Content
        // copies kept missing fields (empty model → 403; then vault → 401).
        if let Some(parent) = shares.parent_core.as_ref() {
            core.share_provider_plane_from(parent);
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
            skill_summary: None,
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
            session_snapshots: None,
            latest_session: None,
            session_configs: None,
            // Shared public identity — refreshed on every dispatch too.
            identity_context: lookup_parent_identity_context(&shares).await,
            protocol_type: Default::default(),
            ..SessionManagerConfig::default()
        };
        let mut sessions = SessionManager::new(Arc::clone(&core), sm_config);
        sessions.set_resolver(resolver);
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

/// Tools forbidden on child hosts (ADR-135 D6 + D12 + D15).
///
/// `chat_history_read` is included because child sessions are never stamped
/// with a Chat binding (invariant 8 / D12 U5) and the child's synthetic
/// `instance_id` cannot pass Gateway `verify_sender_identity` for
/// `/api/intents/chat-history` — leaving the tool registered only produced
/// "No chat_session_id … not bound to a Chat session" failures at runtime.
fn is_child_forbidden_tool(name: &str) -> bool {
    name == "intent_send"
        || name == "subagent_send"
        || name == "rag_query"
        || name == "chat_history_read"
        || name.starts_with("memory_")
}

/// Seed/merge child workspace config files under `{work_dir}/config/`.
///
/// When `parent_work_dir` is set, an empty/missing child MCP catalog is
/// mirrored from the parent so Setup can list the same Gateway catalog
/// servers the primary sees (ADR-135 D15: child = configurable subset).
/// Returns the resolved builtin tool enable list for activate().
fn seed_child_workspace_configs(
    work_dir: &Path,
    parent_work_dir: Option<&Path>,
    code_names: &[String],
    manifest_names: &[String],
    recommended: &[acowork_core::manifest::McpServerDecl],
    manifest: &acowork_core::manifest::AgentManifest,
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
    // First init only — copy parent model/provider/language, then fill empty
    // knobs from the child manifest `[config]`. Later Setup edits stay on the
    // child and must never be overwritten by a parent sync (including a higher
    // max_iterations the user set on purpose).
    match load_agent_config(work_dir) {
        Ok(None) => {
            let mut seeded = parent_work_dir
                .and_then(|p| load_agent_config(p).ok().flatten())
                .map(child_agent_config_from_parent)
                .unwrap_or_default();
            let _ = seeded.seed_from_manifest(&manifest.config_defaults());
            let _ = save_agent_config(work_dir, &seeded);
        }
        Ok(Some(_)) => {
            // Already initialized — leave the child's file alone.
        }
        Err(e) => {
            tracing::warn!(error = %e, "subagent agent_config.json parse failed — seeding defaults");
            let mut seeded = AgentConfig::default();
            let _ = seeded.seed_from_manifest(&manifest.config_defaults());
            let _ = save_agent_config(work_dir, &seeded);
        }
    }

    // MCP: seed or refresh catalog from parent so Tools panel is not blank.
    // Preserve the child's active_names / local / dismissed when present.
    let parent_mcp = parent_work_dir
        .and_then(|p| load_agent_mcp_config(p).ok().flatten());
    let parent_catalog = parent_mcp
        .as_ref()
        .map(|c| c.catalog.clone())
        .unwrap_or_default();
    match load_agent_mcp_config(work_dir) {
        Ok(None) => {
            let seeded = AgentMcpConfig {
                catalog: parent_catalog,
                local: Vec::new(),
                active_names: None,
                recommended: recommended.to_vec(),
                dismissed: Vec::new(),
            };
            let _ = save_agent_mcp_config(work_dir, &seeded);
        }
        Ok(Some(mut cfg)) => {
            let mut dirty = false;
            if cfg.catalog.is_empty() && !parent_catalog.is_empty() {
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
                catalog: parent_catalog,
                local: Vec::new(),
                active_names: None,
                recommended: recommended.to_vec(),
                dismissed: Vec::new(),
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

    Ok(enabled)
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

    // If the turn Active→Idle before this future is polled, the watch may
    // only expose the final Idle — but mark_unchanged()+has_changed still
    // proves a transition happened after deliver.
    if !saw_active && status_rx.has_changed().unwrap_or(false) {
        let st = status_rx.borrow_and_update().clone();
        if st.is_active() {
            saw_active = true;
        } else {
            return WaitOutcome::Idle;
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
                    if fp.0 > p.baseline.0
                        || (fp.0 > 0 && fp.0 == p.baseline.0 && fp.1 != p.baseline.1)
                    {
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
    shares.parent_sessions.cancel_handle(sid).await
}

/// First-init projection: parent knobs the child may start with.
/// Identity / chat_router / search stay child-local (D15 hides those in Setup).
fn child_agent_config_from_parent(
    parent: crate::middleware::domain::agent::config::AgentConfig,
) -> crate::middleware::domain::agent::config::AgentConfig {
    // Copy parent Setup knobs (incl. max_iterations). `seed_from_manifest`
    // only fills fields still `None`, so a deliberate parent/Setup value
    // wins over the package default. D19 constrains brief/reply size, not
    // iteration ceilings.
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
/// primary session table is already bound (ordering race / older install).
async fn adopt_provider_plane_via_sessions(shares: &ParentShares, child: &mut AgentCore) {
    let Some(parent_core) = shares.parent_sessions.agent_core().await else {
        return;
    };
    child.share_provider_plane_from(&parent_core);
}

/// Per-session wiring inherited from the parent exec turn for one child
/// dispatch — the [`crate::service::ParentSessionWiring`] DTO the parent port
/// hands out, plus the fallback chain that fills it when the parent exec
/// session carries nothing of its own.
///
/// The chain (session → agent defaults → `agent_config.json`) is domain
/// knowledge and stays here; the port only reports what the primary *has*.
fn parent_session_seed(
    wiring: &ParentSessionWiring,
) -> Option<crate::middleware::domain::agent::session::intent_routing::SessionSeed> {
    if wiring.model.is_none()
        && wiring.provider.is_none()
        && wiring.reasoning_effort.is_none()
        && wiring.workspace.is_none()
    {
        return None;
    }
    Some(
        crate::middleware::domain::agent::session::intent_routing::SessionSeed {
            model: wiring.model.clone(),
            provider: wiring.provider.clone(),
            workspace: wiring.workspace.clone(),
            reasoning_effort: wiring.reasoning_effort.clone(),
        },
    )
}

async fn lookup_parent_resolver(
    shares: &ParentShares,
) -> Option<Arc<std::sync::RwLock<WorkspaceResolver>>> {
    shares.parent_sessions.workspace_resolver().await
}

async fn lookup_parent_identity_context(shares: &ParentShares) -> Option<String> {
    shares.parent_sessions.identity_context().await
}

/// Refresh parent project roots onto the child host's live resolver.
async fn sync_child_resolver_workspaces(
    shares: &ParentShares,
    child_sessions: &Arc<Mutex<SessionManager>>,
) {
    let Some(parent_res) = lookup_parent_resolver(shares).await else {
        return;
    };
    // Take the parent roots OUT and drop the parent guard before touching the
    // child's: this path runs on the parent's dispatch while `ensure_host`
    // reads the same two resolvers, and holding one while waiting for the
    // other is a deadlock with a slow disk read in the middle.
    let parent_snapshot = {
        let parent_guard = parent_res.read().unwrap_or_else(|e| e.into_inner());
        parent_guard.clone()
    };
    let sm = child_sessions.lock().await;
    let Some(child_res) = sm.resolver() else {
        return;
    };
    let mut child_guard = child_res.write().unwrap_or_else(|e| e.into_inner());
    child_guard.merge_parent_workspaces(&parent_snapshot);
}

/// Always mirror the parent's shared identity text onto the child host.
async fn sync_child_identity_from_parent(
    shares: &ParentShares,
    child_sessions: &Arc<Mutex<SessionManager>>,
) {
    let identity = lookup_parent_identity_context(shares).await;
    let mut sm = child_sessions.lock().await;
    sm.set_identity_context_text(identity);
}

/// Build per-session seed from the parent exec session that issued `intent_send`.
async fn lookup_parent_session_seed(
    shares: &ParentShares,
    parent_session_id: Option<&str>,
) -> Option<ParentSessionWiring> {
    // Two independent reads of the primary, each releasing its own lock before
    // the next: the parent's exec session, then the agent-level defaults that
    // stand in when the session carries nothing.
    let mut seed = match parent_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => shares
            .parent_sessions
            .session_wiring(sid)
            .await
            .unwrap_or_default(),
        None => ParentSessionWiring::default(),
    };
    let agent_defaults = shares.parent_sessions.agent_defaults().await;

    if seed.model.is_none() {
        seed.model = agent_defaults.model;
        if seed.provider.is_none() {
            seed.provider = agent_defaults.provider;
        }
    }
    if seed.account_id.is_none() {
        seed.account_id = agent_defaults.account_id;
    }

    if seed.model.is_none() {
        let defaults = crate::middleware::domain::agent::config::AgentSessionDefaults::load(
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

    if seed.model.is_none()
        && seed.provider.is_none()
        && seed.reasoning_effort.is_none()
        && seed.account_id.is_none()
        && seed.workspace.is_none()
    {
        return None;
    }
    Some(seed)
}

/// Re-apply parent per-session settings onto the child session on every
/// dispatch (model / provider / account / reasoning / workspace).
///
/// Unlike the old "stamp only when missing" path, this always mirrors the
/// parent so a mid-run workspace or model switch on the primary reaches the
/// next `intent_send(subagent:…)`.
fn sync_child_session_from_parent(
    sm: &mut SessionManager,
    session_id: &str,
    seed: Option<&ParentSessionWiring>,
) {
    let Some(seed) = seed else {
        return;
    };

    if let Some(model) = seed.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let current = sm
            .get_session(session_id)
            .and_then(|h| h.conversation.as_ref())
            .and_then(|c| c.model())
            .unwrap_or_default();
        let current_provider = sm
            .get_session(session_id)
            .and_then(|h| h.conversation.as_ref())
            .and_then(|c| c.provider())
            .unwrap_or_default();
        let current_account = sm
            .get_session(session_id)
            .and_then(|h| h.conversation.as_ref())
            .and_then(|c| c.account_id())
            .unwrap_or_default();
        // A field the parent does not set is not a command to clear it: the
        // parent exec session may have no provider/account of its own (a
        // provider-plane default), and writing `None` here would strip the
        // child of the one it already resolved (review m9).
        let want_provider = seed
            .provider
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| current_provider.clone());
        let want_account = seed
            .account_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| current_account.clone());
        if current != model
            || current_provider != want_provider
            || current_account != want_account
        {
            let switch_provider = (!want_provider.trim().is_empty()).then(|| want_provider.clone());
            let switch_account = (!want_account.trim().is_empty()).then(|| want_account.clone());
            if let Err(e) = sm.route_model_switch(
                session_id,
                model.to_string(),
                switch_provider,
                switch_account,
            ) {
                tracing::warn!(
                    session_id = %session_id,
                    model = %model,
                    error = %e,
                    "ADR-135: failed to sync parent model onto child session"
                );
            }
        }
    }

    if let Some(effort) = seed
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let current = sm
            .get_session(session_id)
            .and_then(|h| h.conversation.as_ref())
            .and_then(|c| c.reasoning_effort())
            .unwrap_or_default();
        if current != effort
            && let Err(e) = sm.route_reasoning_effort(session_id, effort.to_string())
        {
            tracing::warn!(
                session_id = %session_id,
                effort = %effort,
                error = %e,
                "ADR-135: failed to sync parent reasoning_effort onto child session"
            );
        }
    }

    if let Some(workspace) = seed
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let current = sm
            .get_session(session_id)
            .map(|h| {
                h.workspace_id
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        if current != workspace {
            sm.route_workspace_switch(session_id, workspace);
        }
    }

    // temperature / context_window / shell_approval_threshold: child owns
    // these after first set (Setup / agent_config). Seed only when the child
    // session meta still has no override — never overwrite a user edit.
    seed_child_session_overrides_if_empty(sm, session_id, seed);
}

/// One-shot session overrides from the parent when the child meta is empty.
fn seed_child_session_overrides_if_empty(
    sm: &SessionManager,
    session_id: &str,
    seed: &ParentSessionWiring,
) {
    let Some(conv) = sm
        .get_session(session_id)
        .and_then(|h| h.conversation.as_ref())
    else {
        return;
    };
    let mut delta =
        crate::middleware::domain::agent::session_config::SessionConfigDelta::default();
    let mut any = false;
    if conv.temperature().is_none()
        && let Some(t) = seed.temperature
    {
        delta.temperature = Some(t);
        any = true;
    }
    if conv.context_window().is_none()
        && let Some(cw) = seed.context_window
    {
        delta.context_window = Some(cw);
        any = true;
    }
    if conv.shell_approval_threshold().is_none()
        && let Some(ref th) = seed.shell_approval_threshold
        && !th.trim().is_empty()
    {
        delta.shell_approval_threshold = Some(th.clone());
        any = true;
    }
    if any {
        conv.apply_config(&delta);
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
fn assistant_fingerprint_locked(sm: &SessionManager, session_id: &str) -> (usize, String) {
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

/// Every `{parent}/subagents/*/workspace/conversations` directory that holds a
/// child session store (ADR-135 D17).
///
/// ONE walk for both token aggregations: the fold into `agent_total_*` at
/// Phase B and the `GET …/token-stats` merge must never disagree about which
/// child workspaces exist.
fn subagent_conversation_dirs(parent_work_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let root = parent_work_dir.join("subagents");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return out;
    };
    for ent in entries.flatten() {
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let conv = ent.path().join("workspace").join("conversations");
        if conv.is_dir() {
            out.push(conv);
        }
    }
    out
}

/// Sum `token_stats` across `{parent}/subagents/*/workspace/conversations`.
///
/// Used at Phase B to fold historical child spend into parent `agent_total_*`
/// (live child calls share the same counter Arcs after host ensure).
pub(crate) fn sum_subagent_workspace_token_totals(parent_work_dir: &Path) -> (u64, u64, u64, u64) {
    let mut totals = (0u64, 0u64, 0u64, 0u64);
    for conv in subagent_conversation_dirs(parent_work_dir) {
        let Ok(store) = crate::middleware::domain::conversation::session_meta_store(&conv) else {
            continue;
        };
        let Ok(rows) = store.token_stats() else {
            continue;
        };
        for row in rows {
            totals.0 = totals.0.saturating_add(row.total_input);
            totals.1 = totals.1.saturating_add(row.total_output);
            totals.2 = totals.2.saturating_add(row.total_cache_read);
            totals.3 = totals.3.saturating_add(row.total_cache_write);
        }
    }
    totals
}

/// Merge child `token_stats` rows into a parent list by `(provider, model)`.
pub(crate) fn merge_token_stats_rows(
    into: &mut Vec<acowork_core::session_meta::TokenStatsRow>,
    extra: Vec<acowork_core::session_meta::TokenStatsRow>,
) {
    for row in extra {
        if let Some(existing) = into
            .iter_mut()
            .find(|r| r.provider == row.provider && r.model == row.model)
        {
            existing.total_input = existing.total_input.saturating_add(row.total_input);
            existing.total_output = existing.total_output.saturating_add(row.total_output);
            existing.total_cache_read = existing
                .total_cache_read
                .saturating_add(row.total_cache_read);
            existing.total_cache_write = existing
                .total_cache_write
                .saturating_add(row.total_cache_write);
            // Cost is only known when every contributing row priced itself:
            // one side missing a cost must not erase the other side's number
            // (the panel collapses `None` to "—", which hides real spend).
            existing.total_cost = match (existing.total_cost, row.total_cost) {
                (Some(a), Some(b)) => Some(a + b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
        } else {
            into.push(row);
        }
    }
}

/// Collect every child workspace `token_stats` row under `parent_work_dir`.
///
/// Blocking (directory walk + one SQLite open per child): callers on a tokio
/// worker must go through `spawn_blocking` — see
/// `RuntimeSessionMetadataService::token_stats`.
pub(crate) fn collect_subagent_token_stats_rows(
    parent_work_dir: &Path,
) -> (Vec<acowork_core::session_meta::TokenStatsRow>, bool) {
    let mut rows = Vec::new();
    let mut consistent = true;
    for conv in subagent_conversation_dirs(parent_work_dir) {
        let Ok(store) = crate::middleware::domain::conversation::session_meta_store(&conv) else {
            continue;
        };
        match store.token_stats() {
            Ok(extra) => merge_token_stats_rows(&mut rows, extra),
            Err(_) => consistent = false,
        }
        if !store.token_stats_consistent().unwrap_or(false) {
            consistent = false;
        }
    }
    (rows, consistent)
}

/// Releases this turn's child→parent projection on drop (D12 U4).
///
/// Same shape as [`ChildStopOnDrop`]: the binding is released by the turn's
/// own lifetime. `finish_dispatch` drops it first thing for a turn that
/// completes; a cancelled or panicking `intent_send` never reaches
/// `finish_dispatch`, so an explicit unbind there left a phantom
/// `live_status = running` entry and leaked the map entry.
struct ProjectionGuard {
    router: Arc<SubagentCardRouter>,
    child_session_id: String,
}

impl Drop for ProjectionGuard {
    fn drop(&mut self) {
        // One refcount decrement, so a second in-flight dispatch on the same
        // child session keeps its own binding.
        self.router.unbind_projection(&self.child_session_id);
        // Best-effort card cleanup: `pending` is a tokio mutex and a drop may
        // not await. A write-back slot left behind belongs to a turn whose
        // child is being stopped anyway (`ChildStopOnDrop`).
        if let Ok(mut pending) = self.router.pending.try_lock() {
            pending.retain(|_, p| p.child_session_id != self.child_session_id);
        }
    }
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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
        // Line-1 envelope (survives ADR-035 5-line truncation) + body + footer.
        let header_at = ok.content.find("delivery: in-process").expect("header");
        let body_at = ok.content.find("hello from child").expect("body");
        let footer_at = ok.content.find("---\nSubagent").expect("footer");
        assert!(header_at < body_at, "envelope header must lead for UI truncation");
        assert!(body_at < footer_at, "reply must precede trailing footer");
        assert!(
            subagent_result_meta("subagent_send", &ok.content).is_some(),
            "metadata extractor must see session_id"
        );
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
        let parent_sid = parent_sm.create_frontend_session(None, None, None, None).await.unwrap();
        if let Some(h) = parent_sm.cancel_handle(&parent_sid) {
            h.cancel(CancellationReason::UserStop {
                source: StopSource::Test,
                reason: "test".into(),
            });
        }
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(Some(Arc::new(Mutex::new(parent_sm)))));
        // The real composition-root port over the same slot the Runtime uses.
        let slot: Arc<dyn crate::service::ParentSessionPort> = Arc::new(
            crate::startup::parent_session_port::SlottedParentSessionPort::new(slot),
        );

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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
        router.bind_projection("child-sid", "parent-sid", "researcher");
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

    /// D6 / D12 / D15: child hosts never expose intent_send / subagent_send /
    /// memory / chat_history.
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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
            !names.iter().any(|n| n == "intent_send" || n == "subagent_send"),
            "child must not register intent_send/subagent_send; got {names:?}"
        );
        assert!(
            !names.iter().any(|n| {
                n.starts_with("memory_") || n == "rag_query" || n == "chat_history_read"
            }),
            "child must not register memory/rag/chat_history tools; got {names:?}"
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

    /// Host `dispatch` still maps the same conversation_id onto one child
    /// session (routing primitive). Production `intent_send` for `subagent:*`
    /// never passes one — each tool call is atomic / one-shot.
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
        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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

        let slot: Arc<dyn crate::service::ParentSessionPort> =
            Arc::new(crate::service::parent_session::NoParentSession);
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
            }],
            local: Vec::new(),
            active_names: Some(vec!["pm".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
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
            !tools
                .tools
                .iter()
                .any(|t| t.name == "intent_send" || t.name == "subagent_send"),
            "child Setup must not enable intent_send/subagent_send"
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

    #[test]
    fn merge_token_stats_rows_sums_same_model() {
        let mut parent = vec![acowork_core::session_meta::TokenStatsRow {
            provider: "openai".into(),
            model: "gpt".into(),
            total_input: 100,
            total_output: 20,
            total_cache_read: 1,
            total_cache_write: 2,
            total_cost: Some(1.5),
        }];
        merge_token_stats_rows(
            &mut parent,
            vec![
                acowork_core::session_meta::TokenStatsRow {
                    provider: "openai".into(),
                    model: "gpt".into(),
                    total_input: 50,
                    total_output: 10,
                    total_cache_read: 3,
                    total_cache_write: 4,
                    total_cost: Some(0.5),
                },
                acowork_core::session_meta::TokenStatsRow {
                    provider: "anthropic".into(),
                    model: "sonnet".into(),
                    total_input: 7,
                    total_output: 8,
                    total_cache_read: 0,
                    total_cache_write: 0,
                    total_cost: None,
                },
            ],
        );
        assert_eq!(parent.len(), 2);
        let gpt = parent.iter().find(|r| r.model == "gpt").unwrap();
        assert_eq!(gpt.total_input, 150);
        assert_eq!(gpt.total_output, 30);
        assert_eq!(gpt.total_cache_read, 4);
        assert_eq!(gpt.total_cache_write, 6);
        assert_eq!(gpt.total_cost, Some(2.0));
        let sonnet = parent.iter().find(|r| r.model == "sonnet").unwrap();
        assert_eq!(sonnet.total_input, 7);
        assert_eq!(sonnet.total_cost, None);
    }

    #[test]
    fn merge_token_stats_rows_keeps_the_present_cost_side() {
        // `total_cost` is `Option` because a provider may not price a model at
        // all. A missing side means "no price known here", never "the total is
        // zero" — dropping the parent's cost the moment a child row reports
        // `None` would silently erase real spend from the panel.
        let row = |model: &str, cost: Option<f64>| acowork_core::session_meta::TokenStatsRow {
            provider: "openai".into(),
            model: model.into(),
            total_input: 1,
            total_output: 1,
            total_cache_read: 0,
            total_cache_write: 0,
            total_cost: cost,
        };
        let mut parent = vec![row("parent-has-cost", Some(1.0)), row("child-has-cost", None)];
        merge_token_stats_rows(
            &mut parent,
            vec![row("parent-has-cost", None), row("child-has-cost", Some(2.5))],
        );
        assert_eq!(
            parent
                .iter()
                .find(|r| r.model == "parent-has-cost")
                .unwrap()
                .total_cost,
            Some(1.0),
            "a child row without a price must not erase the parent's cost"
        );
        assert_eq!(
            parent
                .iter()
                .find(|r| r.model == "child-has-cost")
                .unwrap()
                .total_cost,
            Some(2.5),
            "a priced child row must contribute its cost to an unpriced parent row"
        );
    }

    // ── review M3: coverage for the new observability surface ──────

    /// D12 U4: the in-flight listing describes a turn that has started and not
    /// finished — and nothing else. A phantom entry would leave the Desktop
    /// capsule showing `live_status = running` forever.
    #[tokio::test]
    async fn in_flight_for_parent_tracks_a_running_turn_only() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let work = tempdir().unwrap();
        let cfg = SubagentsConfig {
            enabled: true,
            ..Default::default()
        };
        let mut mgr = boot_mgr(dir.path(), work.path(), cfg, "hello from child");

        let parent_sid = "1f0d6a52-3c8b-4e77-9a21-5b6c7d8e9f01";
        let mut turn = mgr
            .start_dispatch(SubagentDispatchRequest {
                name: "researcher".into(),
                action: "research".into(),
                params: serde_json::json!({"q": "ping"}),
                conversation_id: None,
                parent_session_id: Some(parent_sid.into()),
            })
            .await
            .expect("start_dispatch");

        let live = mgr.in_flight_for_parent(parent_sid).await;
        assert_eq!(live.len(), 1, "one running child for the parent: {live:?}");
        assert_eq!(live[0]["name"], "researcher");
        assert_eq!(live[0]["session_id"], turn.session_id.as_str());
        assert_eq!(live[0]["live_status"], "running");
        assert!(
            mgr.in_flight_for_parent("2a1e7b63-4d9c-4f88-ab32-6c7d8e9f0a12")
                .await
                .is_empty(),
            "another parent's in-flight list must stay empty"
        );

        let wait = wait_for_subagent_turn(&mut turn).await;
        assert!(
            matches!(wait, SubagentTurnResult::Replied { .. }),
            "mock child must reply: {wait:?}"
        );
        mgr.finish_dispatch(turn, wait).await.expect("finish");

        assert!(
            mgr.in_flight_for_parent(parent_sid).await.is_empty(),
            "a finished turn must leave no live entry behind"
        );
    }

    /// The envelope/failure markers are LINE 1 anchors, never a substring
    /// search: a child reply that quotes one further down its body must not
    /// stamp the parent's tool row with a foreign subagent name / session id.
    #[test]
    fn in_process_markers_only_match_at_the_start_of_line_one() {
        let quoted_envelope = concat!(
            "Here is what the docs say:\n\n",
            "Subagent 'researcher' (delivery: in-process, session_id: ",
            "11111111-2222-4333-8444-555555555555, conversation_id: cid-x)\n",
            "and that is all.",
        );
        assert!(
            parse_in_process_envelope(quoted_envelope).is_none(),
            "a quoted envelope inside a reply body is prose, not the answer's header"
        );
        assert!(
            subagent_result_meta("intent_send", quoted_envelope).is_none(),
            "no subagent metadata may be read out of a quoted envelope"
        );

        let quoted_failure = concat!(
            "The last attempt failed with:\n",
            "subagent 'researcher' failed (session_id: ",
            "11111111-2222-4333-8444-555555555555, conversation_id: cid-y): boom",
        );
        assert!(
            parse_in_process_failed(quoted_failure).is_none(),
            "a quoted failure line further down the body is prose"
        );
        assert!(subagent_result_meta("intent_send", quoted_failure).is_none());

        // The real shapes still parse (positive control).
        let real_envelope = concat!(
            "Subagent 'researcher' (delivery: in-process, session_id: ",
            "11111111-2222-4333-8444-555555555555, conversation_id: cid-z)\n",
        );
        assert!(parse_in_process_envelope(real_envelope).is_some());
        assert!(
            parse_in_process_failed(
                "subagent 'researcher' failed (session_id: 11111111-2222-4333-8444-555555555555, conversation_id: cid-w): child panicked"
            )
            .is_some()
        );
    }

    /// ADR-099 as superseded by ADR-135 D18: the parent's per-session model /
    /// provider / workspace mirror onto EVERY dispatch, but the child-owned
    /// overrides are seeded only while the child session has none. A reused
    /// child's own `temperature` / `context_window` win.
    #[tokio::test]
    async fn sync_child_session_from_parent_seeds_overrides_only_when_unset() {
        use crate::middleware::domain::agent::session_config::SessionConfigDelta;

        let work = tempdir().unwrap();
        let child_core = || {
            Arc::new(AgentCore::new(
                RuntimeConfig {
                    agent_instance_id: "9b7c5d31-0a4e-4f62-8c15-1d2e3f4a5b60".into(),
                    work_dir: work.path().to_string_lossy().into(),
                    ..RuntimeConfig::default()
                },
                acowork_core::AgentManifest::from_toml(
                    r#"
                    agent_id = "com.test.child"
                    version = "1.0.0"
                    name = "Child"
                    description = "c"
                    author = "test"
                    runtime_version = "0.1.0"
                    [llm]
                    provider = "mock"
                    model = "test-model"
                    "#,
                )
                .unwrap(),
                Arc::new(MockProvider::single_text("child")),
                vec![],
            ))
        };

        let seed = ParentSessionWiring {
            temperature: Some(0.2),
            context_window: Some(32_000),
            ..Default::default()
        };

        // Reused child: the user already picked its own values.
        let mut sm = SessionManager::new(child_core(), SessionManagerConfig::default());
        sm.set_resolver(Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            work.path().to_string_lossy().as_ref(),
        ))));
        let reused = sm.create_frontend_session(None, None, None, None).await.unwrap();
        if let Some(conv) = sm.get_session(&reused).and_then(|h| h.conversation.clone()) {
            conv.apply_config(&SessionConfigDelta {
                temperature: Some(0.9),
                context_window: Some(128_000),
                ..Default::default()
            });
        }
        sync_child_session_from_parent(&mut sm, &reused, Some(&seed));
        let conv = sm
            .get_session(&reused)
            .and_then(|h| h.conversation.clone())
            .expect("child session");
        assert_eq!(conv.temperature(), Some(0.9), "reused child keeps its own temperature");
        assert_eq!(
            conv.context_window(),
            Some(128_000),
            "reused child keeps its own context window"
        );

        // Fresh child: nothing set yet, so the parent's values seed it.
        let fresh = sm.create_frontend_session(None, None, None, None).await.unwrap();
        sync_child_session_from_parent(&mut sm, &fresh, Some(&seed));
        let conv = sm
            .get_session(&fresh)
            .and_then(|h| h.conversation.clone())
            .expect("fresh child session");
        assert_eq!(conv.temperature(), Some(0.2));
        assert_eq!(conv.context_window(), Some(32_000));
    }

    /// Regression: reclaimed-host Status used to pass `None` as the context
    /// window cap, so the panel showed the model's full window (1.00M) even
    /// when Setup had set a bot-level 232K cap on the child agent_config.
    #[test]
    fn disk_status_context_window_uses_agent_config_not_model_full() {
        use acowork_core::ModelCapabilitiesInfo;
        use crate::middleware::domain::agent::context::build_context_usage_from_persisted;
        use crate::middleware::domain::agent::session_config::resolve_effective_context_window;

        let caps = ModelCapabilitiesInfo {
            context_window: 1_000_000,
            max_output_tokens: 16_384,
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
        };
        let resolved = resolve_effective_context_window(
            None,
            Some(232_000),
            None,
            Some(&caps),
        );
        assert_eq!(resolved, 232_000);
        let ctx = build_context_usage_from_persisted(
            &caps,
            90_300,
            0,
            16_384,
            Some(resolved),
            None,
            None,
            None,
        );
        assert_eq!(ctx.context_window, 232_000);

        // The pre-fix path: None cap → model full window.
        let buggy = build_context_usage_from_persisted(
            &caps,
            90_300,
            0,
            16_384,
            None,
            None,
            None,
            None,
        );
        assert_eq!(buggy.context_window, 1_000_000);
    }

    /// ADR-135 D19: oversized briefs are rejected before a host is woken.
    #[test]
    fn check_subagent_params_size_rejects_over_budget() {
        let ok = serde_json::json!({ "goal": "map auth", "scope": ["src/auth"] });
        assert!(check_subagent_params_size(&ok).is_ok());

        let big = "x".repeat(SUBAGENT_PARAMS_MAX_BYTES + 64);
        let over = serde_json::json!({ "goal": big });
        let err = check_subagent_params_size(&over).expect_err("must reject");
        assert!(err.contains("4"), "{err}");
        assert!(err.contains("D19") || err.contains("subagent_send"), "{err}");
    }

    /// ADR-135 D19: outbound reply is truncated with an explicit marker.
    #[test]
    fn truncate_subagent_reply_marks_overflow() {
        let short = "ok";
        assert_eq!(truncate_subagent_reply(short), short);

        let long = "a".repeat(SUBAGENT_REPLY_MAX_BYTES + 100);
        let out = truncate_subagent_reply(&long);
        assert!(out.len() < long.len());
        assert!(out.contains("[truncated"));
        assert!(out.starts_with("aaa"));
        // Envelope helper must also apply the budget.
        let formatted = format_in_process_tool_result("reviewer", "sid", "cid", &long);
        assert!(formatted.contains("[truncated"));
    }

}
