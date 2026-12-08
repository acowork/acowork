//! Node home directory layout (`{home}/logs`, `runtime-logs`, packages).
//!
//! S1: `NodeConfig::ensure_dirs` is filesystem work, so it is defined
//! here as an inherent impl (same crate — no call site changes) rather
//! than in the configuration data model.

use crate::model::config::NodeConfig;
use crate::model::error::{NodeError, Result};

impl NodeConfig {
    /// Ensure the home directory tree exists (§6.12):
    /// `identity.json`, `logs/`, `packages/`, `runtime-logs/`.
    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in ["logs", "runtime-logs"] {
            let dir = self.home.join(dir);
            std::fs::create_dir_all(&dir).map_err(|e| {
                NodeError::Config(format!(
                    "Failed to create node directory '{}': {}",
                    dir.display(),
                    e
                ))
            })?;
        }
        let packages = self.packages_dir();
        std::fs::create_dir_all(&packages).map_err(|e| {
            NodeError::Config(format!(
                "Failed to create node packages directory '{}': {}",
                packages.display(),
                e
            ))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_dirs_creates_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = NodeConfig {
            home: tmp.path().join("node-home"),
            ..NodeConfig::default()
        };
        cfg.ensure_dirs().unwrap();
        assert!(cfg.home.join("logs").is_dir());
        assert!(cfg.home.join("packages").is_dir());
        assert!(cfg.home.join("runtime-logs").is_dir());
    }
}
