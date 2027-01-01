//! Per-agent builtin-tools config (`agent_tools.json`, ADR-029).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// ── Per-agent builtin-tools config (ADR-029) ───────────────────────────

/// Tools whose operation is required for the Chat ↔ Execution session
/// architecture to function. Disabling them via the user-facing toggle
/// would silently break `chat_history_read` (context retrieval),
/// `intent_send` (agent-to-agent communication), or `topic` (ADR-138 D8
/// group-panel host invite/conclude). They are always included in the
/// dispatch list regardless of the persisted `enabled` flag.
///
/// See [`AgentCore::rebuild_all_tools`] which consumes this list.
pub const PROTECTED_TOOL_NAMES: &[&str] =
    &["chat_history_read", "intent_send", "topic"];

/// Returns `true` when `name` must always be enabled (cannot be turned off
/// by the user or a manifest omission).
pub fn is_protected_tool(name: &str) -> bool {
    PROTECTED_TOOL_NAMES.contains(&name)
}

/// Per-agent builtin tools enable/disable configuration.
///
/// Persisted to `{work_dir}/config/agent_tools.json`.
/// Contains ALL builtin tools — each with an `enabled` flag. The file
/// is the single source of truth once it exists; on first start it is
/// generated from `manifest.toml` `[[tools]]` declarations (or, if no
/// `[[tools]]` is present, every builtin tool is enabled by default).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentToolsConfig {
    /// All builtin tools with their enable status.
    /// Must include every registered builtin tool — call sites
    /// reconcile this list against `all_builtin_tools()` at load time.
    #[serde(default)]
    pub tools: Vec<AgentToolEntry>,
}

/// A single builtin tool entry in `agent_tools.json`.
///
/// Wire/JSON shape (uniform across persisted file and API response):
/// `{ "name": "...", "enabled": bool }`. No extra presentation hint
/// fields — `AgentToolEntry` is plain persisted state.
///
/// **Platform-protected tools** ([`PROTECTED_TOOL_NAMES`]) are always
/// included in the dispatch list and LLM tool definitions regardless of
/// their persisted `enabled` flag. The persistence layer still stores
/// the user's intent, but `rebuild_all_tools` and
/// `rebuild_context_tool_definitions` override it for these names.
//
/// See ADR-029 (per-agent builtin tools) and ADR-052 (tool compression).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentToolEntry {
    /// Tool name (matches `Tool::name()`).
    pub name: String,
    /// Whether this tool is enabled for the agent.
    /// Defaults to `true` when missing in JSON for backward-compatible
    /// additions of new fields.
    #[serde(default = "default_tool_entry_enabled")]
    pub enabled: bool,
}

fn default_tool_entry_enabled() -> bool {
    true
}

impl AgentToolEntry {
    /// Construct a new entry with the given enabled flag.
    pub fn new(name: impl Into<String>, enabled: bool) -> Self {
        Self {
            name: name.into(),
            enabled,
        }
    }
}

/// Filename for per-agent builtin-tools config in the workspace config dir.
const AGENT_TOOLS_CONFIG_FILE: &str = "agent_tools.json";

/// Build the path to the agent builtin-tools config file.
fn tools_config_path(work_dir: &Path) -> PathBuf {
    work_dir.join("config").join(AGENT_TOOLS_CONFIG_FILE)
}

/// Load per-agent builtin-tools config from
/// `workspace/config/agent_tools.json`.
///
/// Returns `Ok(None)` if the file does not exist (first start — caller
/// must then initialize from `manifest.toml` or default-enable every
/// tool).
pub fn load_agent_tools_config(work_dir: &Path) -> Result<Option<AgentToolsConfig>, String> {
    let path = tools_config_path(work_dir);
    if !path.exists() {
        return Ok(None);
    }

    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

    let cfg: AgentToolsConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse {}: {}", path.display(), e))?;

    tracing::info!(
        work_dir = %work_dir.display(),
        tool_count = cfg.tools.len(),
        "Loaded agent builtin-tools config from workspace"
    );

    Ok(Some(cfg))
}

/// Save per-agent builtin-tools config to
/// `workspace/config/agent_tools.json`. Atomic write-tmp-rename.
pub fn save_agent_tools_config(work_dir: &Path, cfg: &AgentToolsConfig) -> Result<(), String> {
    let config_dir = work_dir.join("config");
    std::fs::create_dir_all(&config_dir).map_err(|e| {
        format!(
            "Failed to create config dir {}: {}",
            config_dir.display(),
            e
        )
    })?;

    let path = tools_config_path(work_dir);
    let tmp_path = path.with_extension("tmp");

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize agent tools config: {}", e))?;

    std::fs::write(&tmp_path, &json)
        .map_err(|e| format!("Failed to write {}: {}", tmp_path.display(), e))?;

    std::fs::rename(&tmp_path, &path).map_err(|e| {
        format!(
            "Failed to rename {} -> {}: {}",
            tmp_path.display(),
            path.display(),
            e
        )
    })?;

    tracing::info!(
        work_dir = %work_dir.display(),
        tool_count = cfg.tools.len(),
        "Saved agent builtin-tools config to workspace"
    );

    Ok(())
}

/// Ensure a tool entry exists in `agent_tools.json`.
///
/// If the tool is already present, its `enabled` flag is preserved
/// (respecting the user's preference). If absent, a new entry is
/// appended with `default_enabled`.
///
/// Used by the `SidecarEndpointUpdate` handler to persist dynamically
/// registered tools so that the frontend tool panel and
/// `ConfigSnapshot` queries reflect tools that were not available at
/// startup. Currently unreferenced (`codebase`, the only dynamic tool,
/// is temporarily unregistered) — kept because the dynamic-registration
/// plumbing in `SessionManager` is intact.
///
/// No-op if `agent_tools.json` does not exist yet (it will be created
/// at next startup via the normal `agent_init.rs` flow).
pub fn ensure_tool_in_config(work_dir: &Path, tool_name: &str, default_enabled: bool) {
    match load_agent_tools_config(work_dir) {
        Ok(Some(mut cfg)) => {
            if let Some(existing) = cfg.tools.iter().find(|e| e.name == tool_name) {
                // Already present - respect user's enabled/disabled preference.
                tracing::info!(
                    tool = tool_name,
                    existing_enabled = existing.enabled,
                    default_enabled,
                    "ensure_tool_in_config: tool already present, preserving existing enabled flag"
                );
                return;
            }
            cfg.tools
                .push(AgentToolEntry::new(tool_name, default_enabled));
            tracing::info!(
                tool = tool_name,
                default_enabled,
                "Adding dynamically registered tool to agent_tools.json"
            );
            if let Err(e) = save_agent_tools_config(work_dir, &cfg) {
                tracing::warn!(
                    error = %e,
                    tool = tool_name,
                    "Failed to persist dynamic tool addition to agent_tools.json"
                );
            }
        }
        Ok(None) => {
            tracing::warn!(
                tool = tool_name,
                work_dir = %work_dir.display(),
                "agent_tools.json not found; skipping dynamic tool persistence \
                 (will be created at next startup)"
            );
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                tool = tool_name,
                "Failed to load agent_tools.json for dynamic tool persistence"
            );
        }
    }
}

/// Remove a tool entry from `agent_tools.json`.
///
/// Used by the `SidecarEndpointUpdate` handler when a sidecar goes
/// away (e.g. LSP Relay stopped) so the frontend tool panel no longer
/// shows the now-unavailable tool.
///
/// No-op if the file or the tool entry does not exist.
pub fn remove_tool_from_config(work_dir: &Path, tool_name: &str) {
    match load_agent_tools_config(work_dir) {
        Ok(Some(mut cfg)) => {
            let before = cfg.tools.len();
            cfg.tools.retain(|e| e.name != tool_name);
            if cfg.tools.len() < before {
                tracing::info!(
                    tool = tool_name,
                    "Removing dynamically unregistered tool from agent_tools.json"
                );
                if let Err(e) = save_agent_tools_config(work_dir, &cfg) {
                    tracing::warn!(
                        error = %e,
                        tool = tool_name,
                        "Failed to persist dynamic tool removal to agent_tools.json"
                    );
                }
            }
        }
        Ok(None) => {
            // File doesn't exist - nothing to remove.
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                tool = tool_name,
                "Failed to load agent_tools.json for dynamic tool removal"
            );
        }
    }
}

/// Merge a persisted config with the current set of code-registered
/// builtin tools, producing a fresh list of entries keyed off the
/// *code* registry (not the persisted file) so unknown tools are
/// silently dropped on next save.
///
/// Rules:
/// - Tools present in both -> use persisted `enabled` (user's choice
///   is the single source of truth; never overwrite)
/// - Tools only in code (newly added by Runtime upgrade) -> appended
///   with `enabled = false` (opt-in: new tools require explicit
///   enablement via manifest or frontend)
/// - Tools only in persisted file -> dropped **unless** the name is a
///   conditionally-registered builtin tool (see
///   [`crate::middleware::domain::tools::builtin::CONDITIONALLY_REGISTERED_TOOL_NAMES`]:
///   `rag_query`). Those are valid tools that
///   may simply not be registered *this boot* (their dependency arrives
///   asynchronously after startup), so their persisted `enabled` flag is
///   preserved — dropping it would erase the user's preference. Only
///   genuinely-unknown names (removed by a Runtime upgrade) are dropped.
/// - Platform-protected tool filtering was retired along with the
///   `context_retrieve` / `context_abandon` tool surface (`context_abandon`
///   alone survives, as dead code); the registry now passes entries
///   through verbatim.
pub fn merge_tools_config(
    code_tool_names: &[String],   // from `all_builtin_tools()` registry
    persisted: &[AgentToolEntry], // from agent_tools.json
) -> Vec<AgentToolEntry> {
    let persisted_map: std::collections::HashMap<&str, bool> = persisted
        .iter()
        .map(|e| (e.name.as_str(), e.enabled))
        .collect();

    let code_set: std::collections::HashSet<&str> =
        code_tool_names.iter().map(|s| s.as_str()).collect();

    // Conditionally-registered builtin tools (`rag_query`) are valid
    // tools that may simply not be in the code registry *this boot*
    // (its RAG manifest entry can arrive asynchronously after
    // startup). Their persisted entries must survive the merge, or the
    // startup write-back below would erase the user's preference.
    // See [`crate::middleware::domain::tools::builtin::CONDITIONALLY_REGISTERED_TOOL_NAMES`].
    let conditional_set: std::collections::HashSet<&str> =
        crate::middleware::domain::tools::builtin::CONDITIONALLY_REGISTERED_TOOL_NAMES
            .iter()
            .copied()
            .collect();

    // Log tools that are in persisted but NOT in code registry. Only
    // genuinely-unknown names (removed by a Runtime upgrade) are
    // dropped; conditionally-registered tools are preserved below.
    for entry in persisted {
        if !code_set.contains(entry.name.as_str()) {
            if conditional_set.contains(entry.name.as_str()) {
                tracing::info!(
                    tool = %entry.name,
                    enabled = entry.enabled,
                    "merge_tools_config: preserving conditionally-registered tool not in code registry this boot"
                );
            } else {
                tracing::warn!(
                    tool = %entry.name,
                    enabled = entry.enabled,
                    "merge_tools_config: DROPPING persisted tool not in code registry"
                );
            }
        }
    }
    // Log tools that are in code but NOT in persisted (new tools, default enabled=false)
    for name in code_tool_names {
        if !persisted_map.contains_key(name.as_str()) {
            tracing::info!(
                tool = %name,
                "merge_tools_config: new code-registered tool, defaulting to enabled=false"
            );
        }
    }

    let mut merged: Vec<AgentToolEntry> = code_tool_names
        .iter()
        .map(|name| {
            let user_wants = persisted_map.get(name.as_str()).copied().unwrap_or(false); // new tool → disabled (opt-in)
            AgentToolEntry::new(name, user_wants)
        })
        .collect();

    // Preserve persisted entries for conditionally-registered tools that
    // are absent from the code registry this boot. Their `enabled` flag
    // is the user's single source of truth and must survive the startup
    // merge + write-back (`agent_init.rs`). They are safe to carry in
    // the merged output: `ToolRegistry::activate` only consults
    // `enabled_entries` for tools actually in the registry, so an entry
    // for a not-yet-registered tool is inert until the tool registers.
    for entry in persisted {
        if conditional_set.contains(entry.name.as_str()) && !code_set.contains(entry.name.as_str())
        {
            merged.push(entry.clone());
        }
    }

    merged
}

/// Apply a partial `RuntimeConfigUpdate.builtin_tools_enabled` payload
/// (only listed tool names are touched) onto an existing
/// `AgentToolsConfig` in place. Returns the new full list — a copy of
/// the caller may then persist via `save_agent_tools_config`.
///
/// Tool names in `patch` that are not present in `current` are
/// silently ignored (defensive: future tools should arrive via
/// `merge_tools_config` at startup, not via this incremental path).
///
/// Platform-protected tools ([`PROTECTED_TOOL_NAMES`]) are always written
/// `enabled = true` — Bot Setup / a stale client cannot turn them off
/// (ADR-138 D8 for `topic`; ADR-029 for the chat face).
pub fn apply_builtin_tools_patch(
    current: &[AgentToolEntry],
    patch: &[AgentToolEntry],
) -> Vec<AgentToolEntry> {
    let patch_map: std::collections::HashMap<&str, bool> =
        patch.iter().map(|e| (e.name.as_str(), e.enabled)).collect();

    current
        .iter()
        .map(|e| {
            let patched = if is_protected_tool(&e.name) {
                true
            } else {
                patch_map.get(e.name.as_str()).copied().unwrap_or(e.enabled)
            };
            AgentToolEntry::new(&e.name, patched)
        })
        .collect()
}

/// Initialize an `AgentToolsConfig` from a `manifest.toml`
/// `[[tools]]` tool-names list. Any builtin tool whose name appears
/// in the manifest gets `enabled = true`; everything else gets
/// `enabled = false`. Used when `agent_tools.json` is absent.
pub fn init_tools_config_from_manifest(
    code_tool_names: &[String],
    manifest_tool_names: &[String],
) -> Vec<AgentToolEntry> {
    let manifest_set: std::collections::HashSet<&str> =
        manifest_tool_names.iter().map(|s| s.as_str()).collect();

    code_tool_names
        .iter()
        .map(|name| {
            let enabled = manifest_set.contains(name.as_str());
            AgentToolEntry::new(name, enabled)
        })
        .collect()
}

/// Build the canonical list of builtin tools when no manifest
/// declaration is present: every tool enabled by default
/// (backward-compatible default behavior).
pub fn all_enabled_tools_config(code_tool_names: &[String]) -> Vec<AgentToolEntry> {
    code_tool_names
        .iter()
        .map(|name| AgentToolEntry::new(name, true))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_builtin_tools_patch_force_enables_protected_tools() {
        let current = vec![
            AgentToolEntry::new("topic", true),
            AgentToolEntry::new("intent_send", true),
            AgentToolEntry::new("chat_history_read", true),
            AgentToolEntry::new("shell", true),
        ];
        // Client tries to turn every protected tool off and shell off.
        let patch = vec![
            AgentToolEntry::new("topic", false),
            AgentToolEntry::new("intent_send", false),
            AgentToolEntry::new("chat_history_read", false),
            AgentToolEntry::new("shell", false),
        ];
        let out = apply_builtin_tools_patch(&current, &patch);
        let by: std::collections::HashMap<_, _> =
            out.into_iter().map(|e| (e.name, e.enabled)).collect();
        assert!(by["topic"], "topic stays on");
        assert!(by["intent_send"], "intent_send stays on");
        assert!(by["chat_history_read"], "chat_history_read stays on");
        assert!(!by["shell"], "ordinary tools follow the patch");
    }
}
