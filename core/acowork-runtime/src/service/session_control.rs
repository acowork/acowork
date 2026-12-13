//! Session control service.
//!
//! ADR-040 / ADR-132: wraps session **lifecycle** behind a trait so adapters
//! do not depend on [`SessionManager`](crate::middleware::domain::agent::session::SessionManager)
//! internals.
//!
//! **Impl**: [`crate::middleware::domain::RuntimeSessionControlService`]
//! holds `Arc<Mutex<SessionManager>>` and delegates.
//!
//! Not on this trait (debt D-012 audit):
//! - title / model / reasoning → [`SessionConfigService`](crate::service::SessionConfigService)
//! - chat / stop / continue / retry → [`SessionActionService`](crate::service::SessionActionService)
//!   enqueue + `InboundMessage` (gateway loop → `InboundDispatchService`)

use async_trait::async_trait;

use crate::model::error::Result;
use crate::middleware::domain::agent::session::SessionOpenOutcome;

/// Session lifecycle — create, open, close, delete, visibility, workspace.
#[async_trait]
pub trait SessionControlService: Send + Sync {
    /// HTTP `POST /sessions` create path — same args as
    /// [`SessionManager::create_frontend_session`](crate::middleware::domain::agent::session::SessionManager::create_frontend_session).
    async fn create_frontend_session(
        &self,
        workspace_id: Option<&str>,
        model: Option<&str>,
        provider: Option<&str>,
        initiator: Option<&str>,
    ) -> Result<String>;

    /// Close a session (mark as idle, release resources).
    async fn close_session(&self, session_id: &str) -> Result<()>;

    /// Delete a session and its persisted data.
    async fn delete_session(&self, session_id: &str) -> Result<()>;

    /// Resume a previously closed session.
    ///
    /// `Ok(None)` means the session is missing on disk (HTTP maps to 404).
    /// MQTT lifecycle announce stays in the adapter (debt D-011).
    async fn open_session(&self, session_id: &str) -> Result<Option<SessionOpenOutcome>>;

    /// Stamp a chat binding on an existing session (ADR-099).
    async fn stamp_chat_binding(&self, chat_session_id: Option<&str>, session_id: &str);

    /// Set session visibility (ADR-076).
    ///
    /// Returns `false` when no such session exists (HTTP maps to 404).
    async fn set_session_visibility(
        &self,
        session_id: &str,
        visibility: Option<acowork_core::session_meta::SessionVisibility>,
    ) -> bool;

    /// Switch the workspace for a session
    /// ([`SessionManager::route_workspace_switch`](crate::middleware::domain::agent::session::SessionManager::route_workspace_switch)).
    async fn workspace_switch(&self, session_id: &str, workspace_id: &str);
}
