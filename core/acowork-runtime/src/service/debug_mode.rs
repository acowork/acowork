//! Runtime DevMode toggle (`POST /api/debug/enable|disable`).

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugModeToggle {
    Already,
    Fresh,
    Unavailable,
}

#[async_trait::async_trait]
pub trait DebugModeService: Send + Sync {
    async fn enable(
        &self,
        debug_service: &Arc<
            tokio::sync::Mutex<Option<Arc<dyn crate::service::DebugService>>>,
        >,
        mqtt: &crate::adapter::http::server::SharedMqttClientSlot,
        sessions: &crate::adapter::http::server::SharedSessionManagerSlot,
        debug_port: u32,
    ) -> DebugModeToggle;

    async fn disable(
        &self,
        debug_service: &Arc<
            tokio::sync::Mutex<Option<Arc<dyn crate::service::DebugService>>>,
        >,
        sessions: &crate::adapter::http::server::SharedSessionManagerSlot,
    ) -> DebugModeToggle;
}
