//! Parent-session port for in-process subagent hosts (ADR-135 D14 / D17 / D18).
//!
//! The subagent host domain module needs a small window onto the **parent**
//! agent's live session table: the calling turn's cancel handle (D14 cascade),
//! the per-session LLM wiring a child dispatch mirrors (D18), the parent's
//! project workspace roots and shared identity text (D18), and a nudge to
//! refresh the parent's usage snapshot after a child LLM call (D17).
//!
//! ADR-133: dependencies point inward. The parent session table is an
//! `Arc<RwLock<Option<Arc<Mutex<SessionManager>>>>>` slot owned by the HTTP
//! adapter and filled at Phase B, so naming that type from the domain would
//! point the dependency outward. The domain therefore depends on this trait and
//! the composition root (`startup::parent_session_port`) implements it over the
//! real slot. `None` — an unbound slot, a non-live session — is a normal answer
//! here, never an error: a child dispatch must still run when the primary has
//! nothing to say.
//!
//! Every method is a **read** of the parent: the domain never mutates the
//! parent's state through this port.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::cancellation::CancelHandle;
use crate::middleware::domain::tools::workspace_resolver::WorkspaceResolver;

/// The parent exec session's per-session wiring, as a child dispatch sees it.
///
/// Every field is `Option`: "the parent does not set this" and "the parent sets
/// this to X" are different facts, and D18 mirrors a field only in the first
/// case's absence. A `None` never means "clear the child's value".
#[derive(Debug, Clone, Default)]
pub struct ParentSessionWiring {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning_effort: Option<String>,
    pub account_id: Option<String>,
    /// D18: re-applied on every dispatch — a mid-run workspace switch on the
    /// primary reaches the next `intent_send(subagent:…)`.
    pub workspace: Option<String>,
    /// Seeded once, only while the child session meta carries no override: the
    /// child owns these after first set (Setup / `agent_config.json`).
    pub temperature: Option<f32>,
    pub context_window: Option<u64>,
    pub shell_approval_threshold: Option<String>,
}

/// Agent-level fallbacks the primary stands on when its exec session carries no
/// model / provider / account of its own.
#[derive(Debug, Clone, Default)]
pub struct ParentAgentDefaults {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub account_id: Option<String>,
}

/// The narrow window an in-process subagent host has onto the primary agent.
///
/// The trait is free of adapter types on purpose (ADR-133): the concrete
/// implementation is wired at the composition root, the domain never sees the
/// slot it reads.
#[async_trait]
pub trait ParentSessionPort: Send + Sync {
    /// D14: the parent exec session's cancel handle, for the child-turn
    /// cascade. `None` when no parent session was named or it is not live.
    async fn cancel_handle(&self, session_id: &str) -> Option<CancelHandle>;

    /// D18: the named parent exec session's wiring. `None` when the session is
    /// unknown or not resident (only [`Self::agent_defaults`] applies then).
    async fn session_wiring(&self, session_id: &str) -> Option<ParentSessionWiring>;

    /// D18: the model / provider / account the primary is currently on.
    async fn agent_defaults(&self) -> ParentAgentDefaults;

    /// The primary's live workspace resolver — the project roots a child host
    /// merges into its own (D18).
    async fn workspace_resolver(&self) -> Option<Arc<RwLock<WorkspaceResolver>>>;

    /// The primary's shared identity text block (D18).
    async fn identity_context(&self) -> Option<String>;

    /// The primary's `AgentCore` — the provider plane a child host adopts, and
    /// the last-resort source when `ParentShares::parent_core` is still unset.
    async fn agent_core(&self) -> Option<Arc<AgentCore>>;

    /// D17: push a parent-session `ContextUsage` after a child LLM call
    /// advanced the shared bot-wide token counters, so Desktop refetches
    /// `token-stats` while the parent turn is blocked on `intent_send`.
    ///
    /// Runs on the child's chunk path, so an implementation **must not** wait
    /// on the parent's session mutex: a busy parent is skipped, not awaited.
    async fn refresh_context_usage(&self, session_id: &str);
}

/// No parent session table — a Runtime whose primary is not bound yet, and the
/// unit tests that drive a child host against a `MockProvider` alone.
///
/// Every lookup answers "unknown" and the usage refresh is a no-op, which is
/// exactly what an empty `SharedSessionManagerSlot` used to answer.
pub struct NoParentSession;

#[async_trait]
impl ParentSessionPort for NoParentSession {
    async fn cancel_handle(&self, _session_id: &str) -> Option<CancelHandle> {
        None
    }

    async fn session_wiring(&self, _session_id: &str) -> Option<ParentSessionWiring> {
        None
    }

    async fn agent_defaults(&self) -> ParentAgentDefaults {
        ParentAgentDefaults::default()
    }

    async fn workspace_resolver(&self) -> Option<Arc<RwLock<WorkspaceResolver>>> {
        None
    }

    async fn identity_context(&self) -> Option<String> {
        None
    }

    async fn agent_core(&self) -> Option<Arc<AgentCore>> {
        None
    }

    async fn refresh_context_usage(&self, _session_id: &str) {}
}
