//! Package track for dual-runtime spawn (design 40).
//!
//! Declared in package `manifest.toml` as `package_kind = "external" | "builtin"`.
//! Kept outside [`crate::AgentManifest`]'s required field set so existing
//! struct literals and TOML packs stay compatible; Node reads it via
//! [`parse_package_kind`] / [`resolve_package_kind`].

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Which binary track Node should spawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageKind {
    /// Platform agent loop (`acowork-runtime`).
    #[default]
    Builtin,
    /// Third-party glue (`acowork-external-runtime`).
    External,
}

impl PackageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::External => "external",
        }
    }

    pub fn is_external(self) -> bool {
        matches!(self, Self::External)
    }
}

#[derive(Debug, Deserialize)]
struct PackageKindHint {
    #[serde(default)]
    package_kind: PackageKind,
}

/// Parse `package_kind` from a manifest.toml body. Unknown/missing → Builtin.
pub fn parse_package_kind(manifest_toml: &str) -> PackageKind {
    toml::from_str::<PackageKindHint>(manifest_toml)
        .map(|h| h.package_kind)
        .unwrap_or_default()
}

/// Resolve track from install dir: explicit TOML wins; else `engines/` dir ⇒ External.
pub fn resolve_package_kind(install_path: &Path) -> PackageKind {
    let manifest_path = install_path.join("manifest.toml");
    if let Ok(raw) = std::fs::read_to_string(&manifest_path) {
        let kind = parse_package_kind(&raw);
        if kind.is_external() {
            return kind;
        }
    }
    if install_path.join("engines").is_dir() {
        return PackageKind::External;
    }
    PackageKind::Builtin
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parse_explicit_external() {
        assert_eq!(
            parse_package_kind("package_kind = \"external\"\nagent_id = \"x\"\n"),
            PackageKind::External
        );
    }

    #[test]
    fn parse_missing_is_builtin() {
        assert_eq!(parse_package_kind("agent_id = \"x\"\n"), PackageKind::Builtin);
    }

    #[test]
    fn resolve_engines_dir_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("engines")).unwrap();
        fs::write(
            tmp.path().join("manifest.toml"),
            r#"
agent_id = "com.example.ext"
version = "0.1.0"
name = "Ext"
description = "d"
author = "a"
runtime_version = "0.1.0"
"#,
        )
        .unwrap();
        assert_eq!(
            resolve_package_kind(tmp.path()),
            PackageKind::External
        );
    }
}
