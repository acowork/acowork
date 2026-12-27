//! Load Engine Profiles from an `engines/` directory tree.

use crate::error::{ExtRuntimeError, Result};
use crate::profile::manifest::EngineManifest;
use crate::profile::projection_cfg::ProjectionConfig;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct EngineProfile {
    pub root: PathBuf,
    pub manifest: EngineManifest,
    pub projection: ProjectionConfig,
}

#[derive(Debug, Default, Clone)]
pub struct ProfileCatalog {
    profiles: BTreeMap<String, EngineProfile>,
}

// Clone is used by HTTP smoke tests and future hot-reload snapshots.

impl ProfileCatalog {
    pub fn get(&self, id: &str) -> Option<&EngineProfile> {
        self.profiles.get(id)
    }

    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.profiles.keys().map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &EngineProfile)> {
        self.profiles.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Pick the Profile used for ARP-min meta / primary engine.
    ///
    /// Prefer an explicit id; else the sole profile; else the first non-`fake_acp`
    /// by sorted id (HashMap iteration is nondeterministic — never use it for
    /// the bound engine of a serve process).
    pub fn primary(&self, prefer: Option<&str>) -> Option<&EngineProfile> {
        if let Some(id) = prefer
            && let Some(p) = self.get(id)
        {
            return Some(p);
        }
        if self.profiles.len() == 1 {
            return self.profiles.values().next();
        }
        let mut ids: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids.into_iter()
            .find(|id| *id != "fake_acp")
            .and_then(|id| self.profiles.get(id))
            .or_else(|| {
                let mut ids: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
                ids.sort_unstable();
                ids.first().and_then(|id| self.profiles.get(*id))
            })
    }
}

/// Load every `engines/<id>/manifest.toml` under `engines_dir`.
///
/// Missing `projection.toml` yields Driver defaults (empty override tables).
pub fn load_engines_dir(engines_dir: &Path) -> Result<ProfileCatalog> {
    let mut catalog = ProfileCatalog::default();
    if !engines_dir.exists() {
        return Err(ExtRuntimeError::InvalidProfile {
            path: engines_dir.display().to_string(),
            message: "engines directory does not exist".into(),
        });
    }

    let mut entries: Vec<_> = std::fs::read_dir(engines_dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let root = entry.path();
        let manifest_path = root.join("manifest.toml");
        if !manifest_path.exists() {
            tracing::warn!(
                path = %manifest_path.display(),
                "skipping engine dir without manifest.toml"
            );
            continue;
        }
        let profile = load_profile_dir(&root)?;
        let id = profile.manifest.id.clone();
        if id != entry.file_name().to_string_lossy() {
            return Err(ExtRuntimeError::InvalidProfile {
                path: manifest_path.display().to_string(),
                message: format!(
                    "manifest id `{id}` must match directory name `{}`",
                    entry.file_name().to_string_lossy()
                ),
            });
        }
        if catalog.profiles.contains_key(&id) {
            return Err(ExtRuntimeError::InvalidProfile {
                path: manifest_path.display().to_string(),
                message: format!("duplicate profile id `{id}`"),
            });
        }
        catalog.profiles.insert(id, profile);
    }

    Ok(catalog)
}

pub fn load_profile_dir(root: &Path) -> Result<EngineProfile> {
    let manifest_path = root.join("manifest.toml");
    let raw = std::fs::read_to_string(&manifest_path)?;
    let manifest: EngineManifest = toml::from_str(&raw)?;
    let hint = manifest_path.display().to_string();
    manifest
        .validate(&hint)
        .map_err(|message| ExtRuntimeError::InvalidProfile {
            path: hint.clone(),
            message,
        })?;

    let projection_path = root.join("projection.toml");
    let projection = if projection_path.exists() {
        let raw = std::fs::read_to_string(&projection_path)?;
        let cfg: ProjectionConfig = toml::from_str(&raw)?;
        let ph = projection_path.display().to_string();
        cfg.validate(&ph)
            .map_err(|message| ExtRuntimeError::InvalidProfile {
                path: ph,
                message,
            })?;
        cfg
    } else {
        ProjectionConfig::default()
    };

    Ok(EngineProfile {
        root: root.to_path_buf(),
        manifest,
        projection,
    })
}

/// Merge catalogs: `overlay` wins on id collision (user dir over built-in).
pub fn merge_catalogs(base: ProfileCatalog, overlay: ProfileCatalog) -> ProfileCatalog {
    let mut out = base;
    for (id, profile) in overlay.profiles {
        out.profiles.insert(id, profile);
    }
    out
}
