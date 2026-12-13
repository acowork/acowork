//! Effective avatar and instance name (`GET|PUT /agents/{id}/avatar-config`).

use std::path::Path;

use crate::middleware::domain::agent::level_config::SharedAgentCore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarView {
    pub agent_id: String,
    pub avatar: Option<String>,
    pub builtin_avatar: Option<String>,
    pub name: String,
    pub source: String,
}

/// Incoming fields. `None` = leave unchanged. `Some("")` = clear.
#[derive(Debug, Clone, Default)]
pub struct AvatarPatch {
    pub avatar: Option<String>,
    pub builtin_avatar: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug)]
pub enum AvatarWriteError {
    Invalid(String),
    Persist(String),
    NameClear,
    NameInvalid(String),
    Effective(String),
}

#[async_trait::async_trait]
pub trait AvatarConfigService: Send + Sync {
    fn effective(
        &self,
        instance_id: &str,
        package_dir: &Path,
        work_dir: &Path,
    ) -> Result<AvatarView, String>;

    async fn update(
        &self,
        instance_id: &str,
        package_dir: &Path,
        work_dir: &Path,
        core: &SharedAgentCore,
        patch: AvatarPatch,
    ) -> Result<AvatarView, AvatarWriteError>;
}
