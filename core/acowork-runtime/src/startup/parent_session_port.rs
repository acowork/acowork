//! Composition-root implementation of [`crate::service::ParentSessionPort`]
//! (ADR-135 D14 / D17 / D18).
//!
//! The primary agent's session table is the HTTP adapter's late-bound
//! `SharedSessionManagerSlot`: created in Phase A, filled in Phase B. Only the
//! composition root is allowed to name it — the subagent host domain depends on
//! the port trait instead, which is what keeps the dependency pointing inward
//! (ADR-133).

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::adapter::http::server::SharedSessionManagerSlot;
use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::session::session_manager::SessionManager;
use crate::middleware::domain::cancellation::CancelHandle;
use crate::middleware::domain::tools::workspace_resolver::WorkspaceResolver;
use crate::service::parent_session::{
    ParentAgentDefaults, ParentSessionPort, ParentSessionWiring,
};

/// Reads the primary agent's session table through the Phase-B slot.
pub(crate) struct SlottedParentSessionPort {
    slot: SharedSessionManagerSlot,
}

impl SlottedParentSessionPort {
    pub(crate) fn new(slot: SharedSessionManagerSlot) -> Self {
        Self { slot }
    }

    /// Clone the parent `SessionManager` Arc out of the slot.
    ///
    /// Cloning the Arc (rather than holding the slot's read guard) keeps the
    /// slot's own lock the only thing a Phase-B fill can ever block on.
    async fn parent(&self) -> Option<Arc<Mutex<SessionManager>>> {
        let guard = self.slot.read().await;
        guard.as_ref().map(Arc::clone)
    }
}

#[async_trait]
impl ParentSessionPort for SlottedParentSessionPort {
    async fn cancel_handle(&self, session_id: &str) -> Option<CancelHandle> {
        let sm = self.parent().await?;
        let sm = sm.lock().await;
        sm.cancel_handle(session_id)
    }

    async fn session_wiring(&self, session_id: &str) -> Option<ParentSessionWiring> {
        let sm = self.parent().await?;
        let sm = sm.lock().await;
        let handle = sm.get_session(session_id)?;
        let mut wiring = ParentSessionWiring::default();
        if let Some(conv) = &handle.conversation {
            wiring.model = conv.model().filter(|s| !s.trim().is_empty());
            wiring.provider = conv.provider().filter(|s| !s.trim().is_empty());
            wiring.reasoning_effort = conv.reasoning_effort().filter(|s| !s.trim().is_empty());
            wiring.account_id = conv.account_id().filter(|s| !s.trim().is_empty());
            wiring.workspace = conv.workspace_id().filter(|s| !s.trim().is_empty());
            wiring.temperature = conv.temperature();
            wiring.context_window = conv.context_window();
            wiring.shell_approval_threshold = conv
                .shell_approval_threshold()
                .map(|t| t.label().to_string());
        }
        // The session's live workspace binding outranks the persisted meta: a
        // workspace switch applies to the live session before it is persisted.
        if wiring.workspace.is_none()
            && let Ok(ws) = handle.workspace_id.read()
        {
            let w = ws.trim();
            if !w.is_empty() {
                wiring.workspace = Some(w.to_string());
            }
        }
        // A session opened before the model was persisted still knows its
        // runtime snapshot; the snapshot fills gaps, it never overrides.
        if wiring.model.is_none() {
            let snap = handle.snapshot();
            wiring.model = snap.model.filter(|s| !s.trim().is_empty());
            if wiring.provider.is_none() {
                wiring.provider = snap.provider.filter(|s| !s.trim().is_empty());
            }
            if wiring.account_id.is_none() {
                wiring.account_id = snap.account_id.filter(|s| !s.trim().is_empty());
            }
        }
        Some(wiring)
    }

    async fn agent_defaults(&self) -> ParentAgentDefaults {
        let Some(sm) = self.parent().await else {
            return ParentAgentDefaults::default();
        };
        let sm = sm.lock().await;
        let (model, provider) = sm.current_model_and_provider();
        ParentAgentDefaults {
            model: model.filter(|s| !s.trim().is_empty()),
            provider: provider.filter(|s| !s.trim().is_empty()),
            account_id: sm.current_account_id(),
        }
    }

    async fn workspace_resolver(&self) -> Option<Arc<RwLock<WorkspaceResolver>>> {
        let sm = self.parent().await?;
        let sm = sm.lock().await;
        sm.resolver()
    }

    async fn identity_context(&self) -> Option<String> {
        let sm = self.parent().await?;
        let sm = sm.lock().await;
        sm.identity_context().map(|s| s.to_string())
    }

    async fn agent_core(&self) -> Option<Arc<AgentCore>> {
        let sm = self.parent().await?;
        let sm = sm.lock().await;
        Some(sm.core())
    }

    async fn refresh_context_usage(&self, session_id: &str) {
        // Runs on the child's chunk path: the parent turn is blocked on
        // `intent_send` and its session mutex may well be held right now. A
        // refresh that cannot be taken immediately is skipped — the next chunk
        // or the parent's own resume pushes the same numbers.
        let Ok(guard) = self.slot.try_read() else {
            return;
        };
        let Some(sm) = guard.as_ref() else {
            return;
        };
        let Ok(sm) = sm.try_lock() else {
            tracing::debug!(
                session_id = %session_id,
                "ADR-135 D17: parent session busy — usage refresh skipped"
            );
            return;
        };
        sm.emit_persisted_context_usage(session_id);
    }
}
