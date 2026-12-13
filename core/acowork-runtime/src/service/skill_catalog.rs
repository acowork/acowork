//! Skill catalog service — merged package + instance skill reads (ADR-132).
//!
//! Wire DTOs stay in the HTTP adapter; this trait only exposes the
//! registry load so adapters do not call [`crate::middleware::domain::skills`] directly.

use std::path::Path;

use crate::middleware::domain::skills::MergedSkillRegistry;

/// Read-only skill catalog for panel / inspection routes.
pub trait SkillCatalogService: Send + Sync {
    /// Load both skill layers (same policy as the former HTTP helper).
    fn load_merged(&self, package_dir: &Path, work_dir: &Path) -> MergedSkillRegistry;

    /// Effective skill mode. `work_dir` is the instance workspace path
    /// (the same string the former `cli::resolve_skill_mode` took).
    fn resolve_mode(
        &self,
        manifest: &acowork_core::AgentManifest,
        work_dir: &str,
    ) -> acowork_core::SkillMode;
}
