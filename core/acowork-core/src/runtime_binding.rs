//! Per-agent-instance runtime binding (design 40 extension).
//!
//! Bot packages own identity (role / prompts / skills). Which process runs them —
//! builtin `acowork-runtime` or external glue + Engine Profile — is an
//! **instance** preference, not welded into the package `agent_id`.
//!
//! Switching is cold: stop process → write binding → respawn. Blocked while any
//! turn is in flight on that instance.
//!
//! Persistence: `{work_dir}/config/runtime_binding.json` (instance-owned;
//! readable by Node before spawn without the agent process running).

use crate::package_kind::{resolve_package_kind, PackageKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Effective runtime selection for one agent instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeBinding {
    /// Which binary Node should spawn.
    pub track: PackageKind,
    /// External Engine Profile id (`dsh`, `codex`, …). Ignored when `track` is Builtin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
}

impl RuntimeBinding {
    pub fn builtin() -> Self {
        Self {
            track: PackageKind::Builtin,
            profile_id: None,
        }
    }

    pub fn external(profile_id: impl Into<String>) -> Self {
        Self {
            track: PackageKind::External,
            profile_id: Some(profile_id.into()),
        }
    }

    pub fn is_external(&self) -> bool {
        self.track.is_external()
    }
}

/// Profile ids declared under `{install}/engines/<id>/` (sorted).
pub fn package_engine_profile_ids(install_path: &Path) -> Vec<String> {
    let engines = install_path.join("engines");
    let Ok(rd) = std::fs::read_dir(&engines) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir() && e.path().join("manifest.toml").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    ids.sort();
    ids
}

/// Package-declared default when no instance override exists.
///
/// Track from `package_kind` / `engines/` heuristics. For external packages,
/// `profile_id` is the sole (or first sorted) `engines/<id>/` so Node always
/// spawns with `--profile` — otherwise a full platform catalog merge would
/// let `primary(None)` land on an unrelated engine (e.g. antigravity).
pub fn default_binding_from_package(install_path: &Path) -> RuntimeBinding {
    let track = resolve_package_kind(install_path);
    let profile_id = if track.is_external() {
        let ids = package_engine_profile_ids(install_path);
        ids.first().cloned()
    } else {
        None
    };
    RuntimeBinding { track, profile_id }
}

/// Instance override wins; otherwise package default.
pub fn resolve_runtime_binding(
    install_path: &Path,
    instance_override: Option<&RuntimeBinding>,
) -> RuntimeBinding {
    instance_override
        .cloned()
        .unwrap_or_else(|| default_binding_from_package(install_path))
}

/// `{work_dir}/config/runtime_binding.json`
pub fn runtime_binding_path(work_dir: &Path) -> PathBuf {
    work_dir.join("config").join("runtime_binding.json")
}

/// Load instance binding if present and valid JSON.
pub fn load_runtime_binding(work_dir: &Path) -> Option<RuntimeBinding> {
    let path = runtime_binding_path(work_dir);
    let raw = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Persist instance binding (creates `config/` as needed).
pub fn save_runtime_binding(work_dir: &Path, binding: &RuntimeBinding) -> std::io::Result<()> {
    let path = runtime_binding_path(work_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let raw = serde_json::to_string_pretty(binding)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, raw)
}

/// Effective binding for spawn: file override → package default.
pub fn effective_runtime_binding(install_path: &Path, work_dir: &Path) -> RuntimeBinding {
    resolve_runtime_binding(install_path, load_runtime_binding(work_dir).as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn override_wins_over_package() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("manifest.toml"),
            "package_kind = \"external\"\nagent_id = \"x\"\n",
        )
        .unwrap();
        let over = RuntimeBinding::builtin();
        let resolved = resolve_runtime_binding(tmp.path(), Some(&over));
        assert_eq!(resolved.track, PackageKind::Builtin);
    }

    #[test]
    fn package_external_default() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("manifest.toml"),
            "package_kind = \"external\"\nagent_id = \"x\"\n",
        )
        .unwrap();
        let resolved = resolve_runtime_binding(tmp.path(), None);
        assert!(resolved.is_external());
        assert!(resolved.profile_id.is_none()); // no engines/ yet
    }

    #[test]
    fn package_engines_sets_profile_id() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join("manifest.toml"),
            "package_kind = \"external\"\nagent_id = \"x\"\n",
        )
        .unwrap();
        fs::create_dir_all(tmp.path().join("engines/dsh")).unwrap();
        fs::write(tmp.path().join("engines/dsh/manifest.toml"), "id = \"dsh\"\n").unwrap();
        let resolved = default_binding_from_package(tmp.path());
        assert_eq!(resolved.profile_id.as_deref(), Some("dsh"));
    }

    #[test]
    fn roundtrip_file() {
        let tmp = tempfile::tempdir().unwrap();
        let binding = RuntimeBinding::external("codex");
        save_runtime_binding(tmp.path(), &binding).unwrap();
        assert_eq!(load_runtime_binding(tmp.path()).as_ref(), Some(&binding));
    }
}
