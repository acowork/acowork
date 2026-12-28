//! Prompt reload / reset and the builtin-tools live coupling.
//!
//! HTTP maps these outcomes onto status codes. The file writes, the live
//! `AgentCore` push, and the dispatch messages live in the domain impl.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::level_config::SharedDispatchSender;
use crate::middleware::domain::agent::config::AgentToolEntry;
use crate::middleware::domain::package::subagent_host::{
    SetupPromptTarget, SetupTargetError, SubagentHostManager,
};

#[derive(Debug)]
pub struct PromptRuntime {
    pub package_dir: PathBuf,
    pub work_dir: PathBuf,
    pub agent_id: String,
    pub dispatch: SharedDispatchSender,
}

#[derive(Debug)]
pub enum PromptOpError {
    Dispatch(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PromptResetOutcome {
    pub reset: Vec<String>,
    pub unsupported: Vec<String>,
}

#[async_trait::async_trait]
pub trait PromptOpsService: Send + Sync {
    fn overridable_count(&self) -> usize;

    async fn reload_live(
        &self,
        rt: &PromptRuntime,
        core: &Arc<AgentCore>,
    ) -> Result<bool, PromptOpError>;

    /// ADR-135 D18: reset a **child** definition's prompt to the framework
    /// default (`?subagent=<name>` Setup target).
    ///
    /// Refuses (→ `unsupported`) anything that is not the chat identity of an
    /// instance-layer definition: a package-declared definition's prompt is
    /// package content (ADR-124), and workers have no framework default.
    fn reset_subagent_prompt(
        &self,
        target: &SetupPromptTarget,
        files: Option<Vec<String>>,
    ) -> Result<PromptResetOutcome, String>;

    /// Push on-disk child prompts into a live child host, no-op when the host
    /// was never constructed (disk is already authoritative for it).
    async fn reload_subagent_prompts(
        &self,
        mgr: &SubagentHostManager,
        name: &str,
    ) -> Result<bool, SetupTargetError>;

    async fn rebuild_skill_instructions(
        &self,
        package_dir: &Path,
        work_dir: &Path,
        dispatch: &SharedDispatchSender,
        agent_id: &str,
    ) -> bool;

    async fn broadcast_builtin_tools(
        &self,
        rt: &PromptRuntime,
        entries: &[AgentToolEntry],
    );
}
