//! Inbound dispatch table the gateway loop calls after each poll (ADR-133).

use std::path::Path;
use std::sync::Arc;

use crate::middleware::domain::agent::chat_router::ChatSessionManager;
use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::agent::session::SessionManager;
use crate::model::error::Result;
use crate::adapter::mqtt::MqttChunkPublisher;

/// Session-map dispatch. The loop still owns the maps; this trait only
/// names the call so the match table can live under `middleware/domain`.
#[async_trait::async_trait]
pub trait InboundDispatchService: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn dispatch(
        &self,
        session_manager: &Arc<tokio::sync::Mutex<SessionManager>>,
        chat_sessions: &Arc<ChatSessionManager>,
        chat_host: Option<&crate::adapter::http::server::SharedSubagentHostSlot>,
        lifecycle_publisher: &MqttChunkPublisher,
        session_id: String,
        msg: InboundMessage,
        work_dir: &Path,
        node_token: &str,
    ) -> Result<()>;
}
