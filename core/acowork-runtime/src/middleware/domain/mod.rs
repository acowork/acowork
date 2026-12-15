//! Domain middleware — service impls and capability modules (ADR-132).
//!
//! `*_impl` modules realise [`crate::service`] traits. Capability modules
//! (`agent`, `conversation`, `tools`, `providers`, …) live here; call sites
//! use `crate::middleware::domain::*`.
//!
//! Directory layout: one directory per capability — `agent`, `chat`,
//! `conversation`, `debug`, `dispatch`, `embedding`, `memory`, `package`,
//! `prompt`, `providers`, `search`, `security`, `session`, `skills`, `token`,
//! `tools`, `workspace`. Every `*_impl` sits next to the capability it serves,
//! never at this root.

pub mod agent;
pub mod cancellation;
pub mod chat;
pub mod conversation;
pub mod debug;
pub mod dispatch;
pub mod embedding;
pub mod memory;
pub mod package;
pub mod prompt;
pub mod providers;
pub mod search;
pub mod security;
pub mod session;
pub mod skills;
pub mod token;
pub mod tools;
pub mod workspace;

pub use agent::agent_config_impl::RuntimeAgentConfigService;
pub use agent::agent_status_impl::RuntimeAgentStatusService;
pub use agent::agent_tools_impl::RuntimeAgentToolsService;
pub use agent::avatar_config_impl::RuntimeAvatarConfigService;
pub use agent::working_stats_impl::RuntimeWorkingStatsService;
pub use chat::attachment_impl::RuntimeAttachmentService;
pub use chat::chat_usage_impl::RuntimeChatUsageService;
pub use chat::standalone_chat_impl::RuntimeStandaloneChatService;
pub use conversation::conversation_index_impl::RuntimeConversationIndexService;
pub use conversation::round_read_impl::RuntimeRoundReadService;
pub use debug::debug_mode_impl::RuntimeDebugModeService;
pub use debug::debug_service_impl::RuntimeDebugService;
pub use dispatch::inbound_dispatch::RuntimeInboundDispatch;
pub use prompt::prompt_ops_impl::RuntimePromptOpsService;
pub use search::global_search_impl::RuntimeGlobalSearchService;
pub use search::rag_query_impl::RuntimeRagQueryService;
pub use search::search_summary_impl::RuntimeSearchSummaryService;
pub use security::shell_risk_impl::RuntimeShellRiskService;
pub use session::session_action_impl::RuntimeSessionActionService;
pub use session::session_config_impl::{RuntimeSessionConfigService, SharedSessionConfigs};
pub use session::session_control_impl::RuntimeSessionControlService;
pub use session::session_metadata_impl::RuntimeSessionMetadataService;
pub use skills::skill_catalog_impl::RuntimeSkillCatalogService;
pub use token::agent_token_impl::RuntimeAgentTokenService;
pub use workspace::git_query_impl::RuntimeGitQueryService;
pub use workspace::workspace_mutation_impl::RuntimeWorkspaceMutationService;
pub use workspace::workspace_query_impl::RuntimeWorkspaceQueryService;
pub use workspace::workspace_watch_impl::RuntimeWorkspaceWatchService;
