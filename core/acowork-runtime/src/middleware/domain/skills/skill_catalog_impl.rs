//! Thin [`SkillCatalogService`] over [`SkillLayers`] (ADR-132).

use std::path::Path;

use crate::service::skill_catalog::SkillCatalogService;
use crate::middleware::domain::skills::{MergedSkillRegistry, SkillLayers};

/// Stateless production impl — directories come from the caller each time
/// (same as the pre-refactor HTTP `load_registry` helper).
pub struct RuntimeSkillCatalogService;

impl SkillCatalogService for RuntimeSkillCatalogService {
    fn load_merged(&self, package_dir: &Path, work_dir: &Path) -> MergedSkillRegistry {
        SkillLayers::new(package_dir, work_dir).load_or_default()
    }

    fn resolve_mode(
        &self,
        manifest: &acowork_core::AgentManifest,
        work_dir: &str,
    ) -> acowork_core::SkillMode {
        resolve_skill_mode(manifest, work_dir)
    }
}

/// Same priority the CLI helper used (ADR-094):
/// `agent_tools.json` `load_skill.enabled`, then the manifest, then Manual.
pub fn resolve_skill_mode(
    manifest: &acowork_core::AgentManifest,
    work_dir: &str,
) -> acowork_core::SkillMode {
    use crate::middleware::domain::agent::agent_config::load_agent_tools_config;

    let manifest_default = manifest.skills.progressive;
    let work_path = Path::new(work_dir);
    if let Ok(Some(tools_cfg)) = load_agent_tools_config(work_path)
        && let Some(load_skill_enabled) = tools_cfg
            .tools
            .iter()
            .find(|t| t.name == "load_skill")
            .map(|t| t.enabled)
    {
        tracing::debug!(
            load_skill_enabled,
            manifest_default,
            "Skill mode resolved from agent_tools.json"
        );
        return if load_skill_enabled {
            acowork_core::SkillMode::Progressive
        } else {
            acowork_core::SkillMode::Manual
        };
    }
    manifest.skill_mode()
}
