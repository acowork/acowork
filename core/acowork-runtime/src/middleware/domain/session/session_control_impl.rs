//! Thin [`SessionControlService`] façade over [`SessionManager`] (ADR-133 S2a).
//!
//! Behaviour is delegated unchanged: each method locks the shared manager
//! and calls the existing SessionManager API. Composition roots publish one
//! Arc into `HttpState.session_control` (debt D-011). MQTT lifecycle announce
//! for open stays in the HTTP adapter.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::model::error::Result;
use crate::middleware::domain::agent::session::{SessionManager, SessionOpenOutcome};
use crate::service::SessionControlService;
use acowork_core::session_meta::SessionVisibility;

/// Production impl: interior mutability around the existing manager.
pub struct RuntimeSessionControlService {
    session_manager: Arc<Mutex<SessionManager>>,
}

impl RuntimeSessionControlService {
    pub fn new(session_manager: Arc<Mutex<SessionManager>>) -> Self {
        Self { session_manager }
    }

    /// Shared handle for composition roots that already hold the manager.
    pub fn session_manager(&self) -> &Arc<Mutex<SessionManager>> {
        &self.session_manager
    }
}

#[async_trait]
impl SessionControlService for RuntimeSessionControlService {
    async fn create_frontend_session(
        &self,
        workspace_id: Option<&str>,
        model: Option<&str>,
        provider: Option<&str>,
        initiator: Option<&str>,
    ) -> Result<String> {
        self.session_manager
            .lock()
            .await
            .create_frontend_session(workspace_id, model, provider, initiator)
            .await
    }

    async fn close_session(&self, session_id: &str) -> Result<()> {
        self.session_manager
            .lock()
            .await
            .close_session(session_id)
            .await
    }

    async fn delete_session(&self, session_id: &str) -> Result<()> {
        self.session_manager
            .lock()
            .await
            .delete_session(session_id)
            .await;
        Ok(())
    }

    async fn open_session(&self, session_id: &str) -> Result<Option<SessionOpenOutcome>> {
        // MQTT lifecycle announce stays in the adapter (debt D-011).
        self.session_manager
            .lock()
            .await
            .resume_session(session_id)
            .await
    }

    async fn stamp_chat_binding(&self, chat_session_id: Option<&str>, session_id: &str) {
        self.session_manager
            .lock()
            .await
            .stamp_chat_binding(chat_session_id, session_id);
    }

    async fn set_session_visibility(
        &self,
        session_id: &str,
        visibility: Option<SessionVisibility>,
    ) -> bool {
        self.session_manager
            .lock()
            .await
            .set_session_visibility(session_id, visibility)
    }

    async fn workspace_switch(&self, session_id: &str, workspace_id: &str) {
        self.session_manager
            .lock()
            .await
            .route_workspace_switch(session_id, workspace_id);
    }
}
