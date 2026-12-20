//! Service layer — business-logic interfaces for Runtime adapters (ADR-133).
//!
//! Absorbs ADR-040's `usecases` naming into the node-aligned `service`
//! directory. Adapters depend on these traits rather than calling concrete
//! functions directly. Concrete `Runtime*` types live in
//! [`crate::middleware::domain`] and are not re-exported here.

pub mod agent_config;
pub mod agent_status;
pub mod agent_token;
pub mod agent_tools;
pub mod attachment;
pub mod avatar_config;
pub mod chat_usage;
pub mod conversation_index;
pub mod debug_mode;
pub mod debug_service;
pub mod git_query;
pub mod global_search;
pub mod inbound_dispatch;
pub mod instance_identity;
pub mod mcp_install_service;
pub mod mcp_recommendation;
pub(crate) mod package_workspace;
pub mod parent_session;
pub mod prompt_ops;
pub mod rag_query;
pub mod round_read;
pub mod session_action;
pub mod session_config;
pub mod session_control;
pub mod search_summary;
pub mod session_metadata;
pub mod shell_risk;
pub mod skill_catalog;
pub mod standalone_chat;
pub mod working_stats;
pub mod workspace_mutation;
pub mod workspace_query;
pub mod workspace_watch;

// Trait re-exports
pub use agent_config::{
    AgentConfigError, AgentConfigService, ConfigField, ConfigFieldPatch, FieldPatch,
    GetAgentConfigResponse, PutAgentConfigBody, PutAgentConfigResult,
};
pub use agent_status::{AgentStatusReport, AgentStatusService};
pub use agent_token::AgentTokenService;
pub use agent_tools::{
    AgentToolsError, AgentToolsService, BuiltinToolsResponse, McpSelectionApplied, McpServerView,
    McpToolsResponse, MergedToolsResponse, PutBuiltinToolsBody, PutMcpServersBody, PutMcpToolsBody,
};
pub use inbound_dispatch::InboundDispatchService;
pub(crate) use standalone_chat::StandaloneChatService;
pub use attachment::{
    AttachmentError, AttachmentService, StagedUploadParams, UploadFileParams,
    UploadedFileResponse, max_upload_bytes,
};
pub use avatar_config::{AvatarConfigService, AvatarPatch, AvatarView, AvatarWriteError};
pub use chat_usage::ChatUsageService;
pub use conversation_index::{ConversationIndexRebuild, ConversationIndexService};
pub use debug_mode::{DebugModeService, DebugModeToggle};
pub use debug_service::DebugService;
pub use git_query::{
    GitCommitDto, GitDiffKind, GitDiffParams, GitDiffResponse, GitError, GitIndexStatus,
    GitLogParams, GitLogResponse, GitQueryService, GitStatusParams, GitStatusResponse,
    GitWorktreeStatus,
};
pub use global_search::{
    GlobalSearchReport, GlobalSearchRequest, GlobalSearchService, SearchHit, SearchPrep,
};
pub use mcp_install_service::{
    InstallMcpOutcome, InstallMcpRequest, InstallMcpSpec, McpInstallError, McpInstallErrorKind,
    McpInstallService, McpResolvedBy,
};
pub use parent_session::{
    NoParentSession, ParentAgentDefaults, ParentSessionPort, ParentSessionWiring,
};
pub use prompt_ops::{PromptOpError, PromptOpsService, PromptResetOutcome, PromptRuntime};
pub use session_action::SessionActionService;
pub use session_config::SessionConfigService;
pub use session_control::SessionControlService;
pub use session_metadata::{ChatListingScope, SessionMetadataService};
pub use shell_risk::{ShellRiskError, ShellRiskService, ShellRiskView};
pub use skill_catalog::SkillCatalogService;
pub use working_stats::{WorkingStatsError, WorkingStatsReport, WorkingStatsService};
pub use rag_query::{RagQueryError, RagQueryReport, RagQueryService, RagStatus};
pub use round_read::RoundReadService;
pub use search_summary::{
    SearchSummaryService, SummaryError, SummaryJob, SummaryOutcome,
};
pub use workspace_mutation::WorkspaceMutationService;
pub use workspace_query::{WorkspaceError, WorkspaceQueryService};
pub use workspace_watch::{WorkspaceWatchError, WorkspaceWatchService};
