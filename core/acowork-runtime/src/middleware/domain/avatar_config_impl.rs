//! [`AvatarConfigService`] — same read-modify-write the HTTP handler used.

use std::path::Path;

use acowork_core::avatar::{has_avatar_extension, AVATAR_EXTENSIONS};

use crate::middleware::domain::agent::level_config::SharedAgentCore;
use crate::middleware::domain::agent_config::{load_agent_config, update_agent_config, AgentConfig};
use crate::service::avatar_config::{
    AvatarConfigService, AvatarPatch, AvatarView, AvatarWriteError,
};
use crate::service::instance_identity::{apply_name, node_projection, validate_name, IdentityError};

pub struct RuntimeAvatarConfigService;

enum Field {
    Unchanged,
    Clear,
    Set(String),
}

fn normalize(value: &Option<String>) -> Field {
    match value {
        None => Field::Unchanged,
        Some(v) if v.trim().is_empty() => Field::Clear,
        Some(v) => Field::Set(v.trim().to_string()),
    }
}

fn is_plausible_builtin_avatar_id(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    match lower.strip_prefix("icon-") {
        Some(num) => num.parse::<u32>().is_ok_and(|n| (1..=99).contains(&n)),
        None => lower.parse::<u32>().is_ok_and(|n| (1..=99).contains(&n)),
    }
}

/// User pick first, packaged default second, deterministic fallback last.
pub fn resolve_effective_avatar(
    cfg: &AgentConfig,
    manifest: &acowork_core::AgentManifest,
) -> (Option<String>, Option<String>, &'static str) {
    if cfg.avatar.is_some() || cfg.builtin_avatar.is_some() {
        return (cfg.avatar.clone(), cfg.builtin_avatar.clone(), "config");
    }
    if manifest.avatar.is_some() || manifest.builtin_avatar.is_some() {
        return (
            manifest.avatar.clone(),
            manifest.builtin_avatar.clone(),
            "manifest",
        );
    }
    (None, None, "fallback")
}

fn view_from(
    instance_id: &str,
    package_dir: &Path,
    work_dir: &Path,
) -> Result<AvatarView, String> {
    let manifest = crate::middleware::domain::package::loader::load_manifest(package_dir)
        .map_err(|e| format!("package manifest unavailable: {e}"))?;
    let cfg = load_agent_config(work_dir)
        .map_err(|e| format!("agent_config.json unreadable: {e}"))?
        .unwrap_or_default();
    let (avatar, builtin_avatar, source) = resolve_effective_avatar(&cfg, &manifest);
    Ok(AvatarView {
        agent_id: instance_id.to_string(),
        avatar,
        builtin_avatar,
        name: cfg.name.clone().unwrap_or_else(|| manifest.name.clone()),
        source: source.to_string(),
    })
}

fn map_identity(e: IdentityError) -> AvatarWriteError {
    match e {
        IdentityError::Invalid(message) => AvatarWriteError::Invalid(message),
        IdentityError::Persist(message) => AvatarWriteError::Persist(message),
    }
}

#[async_trait::async_trait]
impl AvatarConfigService for RuntimeAvatarConfigService {
    fn effective(
        &self,
        instance_id: &str,
        package_dir: &Path,
        work_dir: &Path,
    ) -> Result<AvatarView, String> {
        view_from(instance_id, package_dir, work_dir)
    }

    async fn update(
        &self,
        instance_id: &str,
        package_dir: &Path,
        work_dir: &Path,
        core: &SharedAgentCore,
        patch: AvatarPatch,
    ) -> Result<AvatarView, AvatarWriteError> {
        let written = update_agent_config(work_dir, |cfg| -> Result<(), IdentityError> {
            match normalize(&patch.avatar) {
                Field::Unchanged => {}
                Field::Clear => cfg.avatar = None,
                Field::Set(value) => {
                    if !has_avatar_extension(&value) {
                        return Err(IdentityError::Invalid(format!(
                            "Invalid avatar path '{value}': only {} are allowed",
                            AVATAR_EXTENSIONS.join(", ")
                        )));
                    }
                    cfg.avatar = Some(value);
                    cfg.builtin_avatar = None;
                }
            }
            match normalize(&patch.builtin_avatar) {
                Field::Unchanged => {}
                Field::Clear => cfg.builtin_avatar = None,
                Field::Set(value) => {
                    if !is_plausible_builtin_avatar_id(&value) {
                        return Err(IdentityError::Invalid(format!(
                            "Invalid builtin_avatar '{value}': expected 'icon-NN' or 1-99"
                        )));
                    }
                    cfg.builtin_avatar = Some(value);
                    cfg.avatar = None;
                }
            }
            Ok(())
        });
        if let Err(e) = written {
            return Err(map_identity(e));
        }

        let new_name = match normalize(&patch.name) {
            Field::Unchanged => None,
            Field::Clear => return Err(AvatarWriteError::NameClear),
            Field::Set(value) => match validate_name(&value) {
                Ok(name) => Some(name),
                Err(e) => return Err(AvatarWriteError::NameInvalid(e.to_string())),
            },
        };

        if let Some(name) = new_name
            && let Err(e) = apply_name(work_dir, core, node_projection(), &name).await
        {
            return Err(map_identity(e));
        }

        view_from(instance_id, package_dir, work_dir).map_err(AvatarWriteError::Effective)
    }
}
