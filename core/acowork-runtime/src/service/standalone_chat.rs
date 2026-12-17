//! Standalone (no MQTT) chat loop (ADR-133).

use crate::model::config::RuntimeConfig;
use crate::model::error::Result;
use crate::startup::context::AgentBootContext;

/// Builds one `AgentLoop` from the Phase A boot context and reads stdin
/// until `/quit` or `/exit`. Gateway mode does not use this trait.
#[async_trait::async_trait(?Send)]
pub(crate) trait StandaloneChatService: Send + Sync {
    async fn run(&self, config: &RuntimeConfig, agent_ctx: &mut AgentBootContext) -> Result<()>;
}
