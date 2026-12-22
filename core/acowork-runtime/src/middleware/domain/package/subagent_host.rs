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

/// Soft ceiling for one in-process subagent turn (ADR-135 sync wait).
pub const SUBAGENT_TURN_TIMEOUT: Duration = Duration::from_secs(600);

/// Shared parent resources installed after Phase B constructs the primary core.
#[derive(Clone)]
pub struct ParentShares {
    pub provider: Arc<dyn Provider>,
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
        let (parent_sid, subagent_name) = {
            let map = self.projections.lock().await;
            match map.get(&child_sid) {
                Some((p, n)) => (p.clone(), n.clone()),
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
}

/// Outcome of waiting for a child turn to go idle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Idle,
    ParentInterrupted,
    Timeout,
}

/// Wait for a started child turn without holding the host-manager mutex.
pub async fn wait_for_subagent_turn(turn: &SubagentTurnWait) -> WaitOutcome {
    wait_for_turn_complete(
        turn.status_rx.clone(),
        turn.parent_cancel.as_ref(),
        SUBAGENT_TURN_TIMEOUT,
        Some(AssistantProgressProbe {
            sessions: Arc::clone(&turn.sessions),
            session_id: turn.session_id.clone(),
            baseline: turn.baseline_assistant_fp.clone(),
        }),
    )
    .await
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
        }
    }

    /// Shared D12 U4 router — also mirrored on `HttpState` so approval
    /// write-back never waits on the host-manager mutex.
    pub fn card_router(&self) -> Arc<SubagentCardRouter> {
        Arc::clone(&self.card_router)
    }

    /// Look up a live host's conversation file for a child session (P3 read-only view).
    pub async fn session_messages_path(
        &self,
        name: &str,
        session_id: &str,
    ) -> Option<PathBuf> {
        let host = self.hosts.get(name)?;
        let sm = host.sessions.lock().await;
        let handle = sm.get_session(session_id)?;
        handle
            .conversation
            .as_ref()
            .map(|c| c.session_path().to_path_buf())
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
                    "origin": "package",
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
            self.drop_host(name);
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

        let sessions = {
            let host = self
                .hosts
                .get(&name)
                .ok_or_else(|| format!("subagent host '{name}' missing after ensure"))?;
            Arc::clone(&host.sessions)
        };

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

        let (session_id, status_rx, child_cancel, baseline_assistant_fp) = {
            let mut sm = sessions.lock().await;
            let (sid, opened_new) = sm
                .route_intent_session(
                    &routing_key,
                    None,
                    None,
                    Some(&shares.parent_instance_id),
                    &[],
                )
                .await
                .map_err(|e| format!("failed to open subagent session: {e}"))?;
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
            let surface =
                TurnSurface::new(String::new(), &message_id, &shares.parent_instance_id, None);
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
                display: None,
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
            sm.send_routed_intent(&sid, msg, RoutedIntent::NextTurn)
                .map_err(|e| format!("failed to deliver subagent intent: {e}"))?;
            let child_cancel = sm.cancel_handle(&sid);
            (sid, status_rx, child_cancel, baseline_assistant_fp)
        };

        // D12 U4: bind child→parent projection for the duration of this turn.
        if let Some(parent_sid) = req
            .parent_session_id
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
        })
    }

    /// Finish a turn after [`wait_for_subagent_turn`] (re-acquire host mutex).
    pub async fn finish_dispatch(
        &mut self,
        turn: SubagentTurnWait,
        wait: WaitOutcome,
    ) -> Result<SubagentDispatchOk, String> {
        turn.card_router.unbind_projection(&turn.session_id).await;

        let mut drop_guard = ChildStopOnDrop {
            sessions: Arc::clone(&turn.sessions),
            session_id: turn.session_id.clone(),
            armed: true,
        };

        let outcome = match wait {
            WaitOutcome::Idle => {
                drop_guard.disarm();
                // D12 U7 / D8: Errored is not active — do not report as ok.
                let errored = {
                    let sm = turn.sessions.lock().await;
                    sm.get_session(&turn.session_id)
                        .map(|h| h.status_rx.borrow().is_errored())
                        .unwrap_or(false)
                };
                if errored {
                    Err(format!(
                        "subagent '{}' failed (session_id: {}, conversation_id: {})",
                        turn.name, turn.session_id, turn.conversation_id
                    ))
                } else {
                    let reply = scrape_last_assistant(&turn.sessions, &turn.session_id).await;
                    Ok(SubagentDispatchOk {
                        content: format!(
                            "Subagent '{}' replied (delivery: in-process, session_id: {}, conversation_id: {}). \
                             For a follow-up in the same conversation pass conversation_id: \"{}\".\n{reply}",
                            turn.name, turn.session_id, turn.conversation_id, turn.conversation_id
                        ),
                        session_id: turn.session_id.clone(),
                        conversation_id: turn.conversation_id.clone(),
                    })
                }
            }
            WaitOutcome::ParentInterrupted => {
                cancel_child(
                    turn.child_cancel.as_ref(),
                    &turn.session_id,
                    "parent_interrupted",
                );
                drop_guard.disarm();
                Err("parent_interrupted".into())
            }
            WaitOutcome::Timeout => {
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
        let turn = self.start_dispatch(req).await?;
        let wait = wait_for_subagent_turn(&turn).await;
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

    /// Unload core/sessions; keep `work_dir` on disk (D13 R2).
    fn drop_host(&mut self, name: &str) {
        if let Some(host) = self.hosts.remove(name) {
            if let Some(abort) = host.bridge_abort {
                abort.abort();
            }
            tracing::info!(
                subagent = %name,
                work_dir = %host.work_dir.display(),
                "ADR-135 D13: reclaimed subagent host (work_dir retained)"
            );
        }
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
            self.drop_host(&victim);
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

        let work_dir = shares.parent_work_dir.join("subagents").join(name);
        std::fs::create_dir_all(&work_dir)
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

        let resolver = Arc::new(std::sync::RwLock::new(WorkspaceResolver::new(
            work_dir.to_string_lossy().as_ref(),
        )));
        let shell_jobs = Arc::new(crate::middleware::domain::tools::shell_jobs::ShellJobManager::new(
            &config.work_dir,
        ));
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
            is_subagent_context: true,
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
            },
            Arc::clone(&shell_jobs),
        ) {
            registry.register(tool);
        }

        let code_names: Vec<String> = registry.all().iter().map(|t| t.name()).collect();
        let manifest_names = manifest.builtin_tool_names();
        let enabled = crate::middleware::domain::agent::config::init_tools_config_from_manifest(
            &code_names,
            &manifest_names,
        );
        // Empty [[tools]] would disable everything; enable all for specialists
        // that omit the section so a reply-only MockProvider path still works
        // with protected tools (intent_send is always merged).
        let enabled = if manifest_names.is_empty() {
            crate::middleware::domain::agent::config::all_enabled_tools_config(&code_names)
        } else {
            enabled
        };
        let active_tools = registry.activate(&manifest, &resolver, 60, &enabled);

        let system_prompt = build_system_prompt(&entry.package_dir)
            .map_err(|e| format!("build subagent system prompt: {e}"))?;

        let core = Arc::new(AgentCore::new(
            config.clone(),
            manifest,
            Arc::clone(&shares.provider),
            active_tools,
        ));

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
            identity_context: None,
            protocol_type: Default::default(),
            ..SessionManagerConfig::default()
        };
        let mut sessions = SessionManager::new(Arc::clone(&core), sm_config);
        sessions.set_resolver(resolver);
        let sessions = Arc::new(Mutex::new(sessions));

        let router = Arc::clone(&self.card_router);
        let sessions_for_bridge = Arc::clone(&sessions);
        let bridge = tokio::spawn(async move {
            while let Some(evt) = child_chunk_rx.recv().await {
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
        tracing::info!(subagent = %name, "ADR-135: subagent host constructed");
        Ok(())
    }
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
    let guard = shares.parent_sessions.read().await;
    let sm = guard.as_ref()?;
    let sm = sm.lock().await;
    sm.cancel_handle(sid)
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

async fn scrape_last_assistant(sessions: &Mutex<SessionManager>, session_id: &str) -> String {
    let path = {
        let sm = sessions.lock().await;
        let handle = match sm.get_session(session_id) {
            Some(h) => h,
            None => return String::new(),
        };
        match &handle.conversation {
            Some(conv) => conv.session_path().to_path_buf(),
            None => return String::new(),
        }
    };
    scrape_assistant_from_path(&path)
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

fn scrape_assistant_from_path(path: &Path) -> String {
    let page = match read_messages_paginated(path, 0, 64, true) {
        Ok(p) => p,
        Err(_) => return String::new(),
    };
    page.messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| m.content.clone())
        .unwrap_or_default()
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
            ok.content.contains("hello from child") || ok.content.contains("delivery: in-process"),
            "content={}",
            ok.content
        );
        assert!(ok.content.contains("delivery: in-process"), "{}", ok.content);
    }

    #[tokio::test]
    async fn parent_cancel_returns_parent_interrupted() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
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
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(pkg, &cfg);
        let mut mgr = SubagentHostManager::from_prepared(&prepared, cfg);
        let slot: crate::adapter::http::server::SharedSessionManagerSlot =
            Arc::new(tokio::sync::RwLock::new(None));
        mgr.install_parent_shares(ParentShares {
            provider: Arc::new(MockProvider::single_text(reply)),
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
            crate::middleware::domain::package::subagents::prepare_subagents_for_boot(dir.path(), &cfg);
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
        let work_dir = work.path().join("subagents").join("researcher");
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
            work.path().join("subagents").join("alpha").is_dir(),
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

    /// D7: same conversation_id reuses the child session.
    #[tokio::test]
    async fn dispatch_reuses_conversation_session() {
        let dir = tempdir().unwrap();
        write_child_pkg(dir.path(), "researcher");
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            dir.path(),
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
}
