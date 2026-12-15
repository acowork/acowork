//! Prompt reload / reset and the builtin-tools live coupling.
//!
//! HTTP maps these outcomes onto status codes. The file writes, the live
//! `AgentCore` push, and the dispatch messages live in the domain impl.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::level_config::SharedDispatchSender;
use crate::middleware::domain::agent::agent_config::AgentToolEntry;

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

    fn reset_files(
        &self,
        package_dir: &Path,
        files: Option<Vec<String>>,
        role: Option<&str>,
        description: &str,
    ) -> Result<PromptResetOutcome, crate::middleware::domain::package::framework_defaults::WriteDefaultError>;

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
