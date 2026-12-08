//! LSP registry data model (ADR-091 §5.3).
//!
//! The merge rules and the key rules, as pure functions over the wire
//! types in `acowork_core::lsp`. No file, no lock, no clock owner: the
//! registry that holds the merged view and the store that persists it
//! both build on this.
//!
//! | rule | where |
//! |------|-------|
//! | preset metadata is refreshed on every merge; the user's `candidate_args` and the install state survive | [`merge_registry`] |
//! | a custom entry whose key collides with a preset key wins, and the collision is reported instead of silently overwritten | [`merge_registry`] `conflicts` |

use indexmap::IndexMap;
use thiserror::Error;

use acowork_core::lsp::{
    LspRegistryFile, LspRuntimeEntry, LspServerEntry, LspServersConfig, LspSource,
};

/// How long a converged probe result stays authoritative before a read
/// triggers a background re-convergence. Mirrors the relay's own status TTL
/// default (`ACOWORK_LSP_STATUS_TTL_SECS`, 1800 s) — the relay caches the
/// probe, this only decides when the Node asks it again.
pub const CONVERGE_TTL: std::time::Duration = std::time::Duration::from_secs(1800);

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("invalid LSP server name {0:?}: use 1-40 chars of [a-z0-9_-], starting with a letter or digit, no dots")]
    InvalidName(String),
    #[error("LSP server {0} already exists")]
    AlreadyExists(String),
    #[error("LSP server {0} not found")]
    NotFound(String),
    #[error("preset LSP server {0} cannot be removed — it comes back from the suite on the next merge")]
    PresetNotRemovable(String),
    #[error("LSP server {0} is already being installed on this node")]
    InstallInFlight(String),
    #[error("registry file error: {0}")]
    Io(String),
}

/// Result of one live probe of a server binary, as reported by the relay
/// (ADR-091 §5.8). Kept as a plain local struct so the Node does not import
/// any relay type — the relay's `/api/lsp/status` JSON is the contract.
#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub installed: bool,
    pub command: Option<String>,
}

/// Merged view handed to callers: the registry plus the collisions found
/// while merging (surfaced in the UI, never silently dropped).
#[derive(Debug, Clone)]
pub struct RegistrySnapshot {
    pub servers: IndexMap<String, LspRuntimeEntry>,
    pub conflicts: Vec<String>,
}

/// preset ∪ custom ∪ state (ADR-091 §5.3).
///
/// Returns `(merged, conflicts)`. Ordering: preset keys in preset-file order
/// first, then custom keys in runtime-file order — both `IndexMap`s, so the
/// harness list is stable across restarts.
pub fn merge_registry(
    preset: &LspServersConfig,
    runtime: LspRegistryFile,
) -> (IndexMap<String, LspRuntimeEntry>, Vec<String>) {
    let mut merged: IndexMap<String, LspRuntimeEntry> = IndexMap::new();
    let mut conflicts = Vec::new();

    for (name, preset_entry) in &preset.servers {
        match runtime.servers.get(name) {
            // A preset key that a user took for their own server: the user's
            // entry wins (never silently overwrite someone's config), and the
            // collision is surfaced so it can be resolved by hand.
            Some(existing) if existing.is_custom() => {
                merged.insert(name.clone(), existing.clone());
                conflicts.push(name.clone());
            }
            // Preset entry: refresh metadata, keep what the user owns.
            Some(existing) => {
                merged.insert(
                    name.clone(),
                    LspRuntimeEntry {
                        metadata: LspServerEntry {
                            candidate_args: existing.metadata.candidate_args.clone(),
                            ..preset_entry.clone()
                        },
                        source: LspSource::Preset,
                        install: existing.install.clone(),
                    },
                );
            }
            None => {
                merged.insert(name.clone(), LspRuntimeEntry::from_preset(preset_entry.clone()));
            }
        }
    }

    for (name, entry) in &runtime.servers {
        if entry.is_custom() && !merged.contains_key(name) {
            merged.insert(name.clone(), entry.clone());
        }
    }

    (merged, conflicts)
}

/// Server key rules: it becomes a URL path segment, a JSON key and (for
/// presets) an install-script name stem, so keep it to a conservative slug.
pub fn validate_server_name(name: &str) -> Result<(), RegistryError> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && !name.contains('.')
            && !name.contains("..")
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if ok { Ok(()) } else { Err(RegistryError::InvalidName(name.to_string())) }
}

pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

