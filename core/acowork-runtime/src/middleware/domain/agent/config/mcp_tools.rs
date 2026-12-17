//! Per-agent MCP tools allowlist (`agent_mcp_tools.json`, ADR-069).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// ── Per-agent MCP tools allowlist (ADR-069) ────────────────────────────
//
// Companion of `AgentMcpConfig` (above) which gates **server-level**
// activation. This section gates **tool-level** activation within an
// active server — the same per-tool opt-in model that ADR-029 brings to
// builtin tools, but applied per-MCP-server.
//
// File: workspace/config/agent_mcp_tools.json
// Schema (v2 — flat per-tool, three-way identity with the GET response
// and PUT request body so the frontend never hardcodes a tool list):
//
// ```jsonc
// {
//   "servers": {
//     "pm": [
//       { "name": "pm_list_tasks",     "enabled": true,  "description": "..." },
//       { "name": "pm_claim_task",     "enabled": true,  "description": "..." },
//       { "name": "pm_create_project", "enabled": false, "description": "..." }
//     ]
//   }
// }
// ```
//
// The frontend never hardcodes any tool name; the runtime reconciles
// persisted choices with the live `tools/list` from each connected
// server at every startup / hot-reload and writes the canonical flat
// list back to `agent_mcp_tools.json`. The frontend reads that file via
// GET and renders directly.

/// Filename for the per-agent MCP tools config.
const AGENT_MCP_TOOLS_CONFIG_FILE: &str = "agent_mcp_tools.json";

fn mcp_tools_config_path(work_dir: &Path) -> PathBuf {
    work_dir.join("config").join(AGENT_MCP_TOOLS_CONFIG_FILE)
}

/// Per-agent MCP tools config (flat per-server list).
///
/// Wire shape matches the GET response and PUT request body — three-way
/// identity between `agent_mcp_tools.json`, the HTTP wire format, and
/// the desktop render.
///
/// `deny_unknown_fields` ensures a v1-shape file
/// (`{"pm": {"enabled_tools": [...]}}`) fails to parse rather than
/// silently mapping to an empty config — there is no automatic
/// migration by design (project is in active development).
///
/// ADR-069 follow-up: `servers` is `IndexMap`, not `HashMap`. Serde
/// serialises the file in iteration order; `HashMap` reshuffles on
/// every reconcile pass, making the Tools-panel tool order reshuffle
/// whenever the user toggles a single tool. `IndexMap` preserves the
/// order `merge_mcp_tools_config` produced (= MCP server's
/// `tools/list` order).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentMcpToolsConfig {
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub servers: IndexMap<String, Vec<AgentMcpToolItem>>,
}

/// Single MCP tool row inside a server's flat list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentMcpToolItem {
    pub name: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl AgentMcpToolItem {
    pub fn new(name: impl Into<String>, enabled: bool) -> Self {
        Self {
            name: name.into(),
            enabled,
            description: None,
        }
    }

    pub fn with_description(
        name: impl Into<String>,
        enabled: bool,
        description: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            enabled,
            description,
        }
    }
}

/// Look up a single tool's `enabled` flag from the flat config.
/// Returns `Some(enabled)` if the row exists, `None` if absent.
pub fn tool_enabled_in(tools: &[AgentMcpToolItem], tool_name: &str) -> Option<bool> {
    tools
        .iter()
        .find(|t| t.name == tool_name)
        .map(|t| t.enabled)
}

/// Minimal MCP tool descriptor used as the input shape for
/// `merge_mcp_tools_config`. Keeps `agent_config` independent of the
/// `acowork-mcp` crate's wire types.
#[derive(Debug, Clone)]
pub struct McpToolDescriptor {
    pub name: String,
    pub description: Option<String>,
}

/// Reconcile persisted MCP tool choices with the live `tools/list`
/// from each connected server. The persisted row's `enabled` flag wins
/// when present; otherwise the package-declared whitelist
/// (`recommended_tools`) decides; otherwise everything is enabled.
/// `description` is always refreshed from the live `tools/list`.
///
/// A server absent from `server_tools` keeps its persisted rows verbatim:
/// absent means "did not connect in this pass" at least as often as it
/// means "gone" — the Gateway 503s every hosted MCP for the first second
/// after boot, so the startup pass regularly reports a single server. The
/// merged config is written back to disk, so dropping the rows here erased
/// the user's per-tool choices and the next (successful) pass rebuilt them
/// from the defaults ("every tool back on after a restart").
pub fn merge_mcp_tools_config(
    persisted: &AgentMcpToolsConfig,
    server_tools: &IndexMap<String, Vec<McpToolDescriptor>>,
    recommended_tools: &IndexMap<String, Vec<String>>,
) -> AgentMcpToolsConfig {
    let mut merged: AgentMcpToolsConfig = AgentMcpToolsConfig::default();

    for (server_name, defs) in server_tools {
        // ADR-104: the default-enabled subset comes from the package's
        // `[[mcp_servers]].tools` whitelist (via `agent_mcp.json`'s
        // `recommended`). No whitelist => "everything on, user opts out",
        // the pre-existing baseline for user-installed servers.
        let defaults = recommended_tools
            .get(server_name)
            .filter(|list| !list.is_empty());
        let prior = persisted.servers.get(server_name);

        let mut items: Vec<AgentMcpToolItem> = Vec::with_capacity(defs.len());
        for def in defs {
            let enabled = match prior.and_then(|rows| tool_enabled_in(rows, &def.name)) {
                Some(user_choice) => user_choice,
                None => match defaults {
                    Some(list) => list.contains(&def.name),
                    None => true,
                },
            };
            items.push(AgentMcpToolItem::with_description(
                def.name.clone(),
                enabled,
                def.description.clone(),
            ));
        }

        merged.servers.insert(server_name.to_string(), items);
    }

    // Servers this pass could not reach keep what the user last chose — see
    // the doc comment above. They are inert while disconnected (`tool_allowed`
    // is only consulted for tools the registry actually exposes), and the
    // desktop renders servers from `mcp_servers_defs`, so a row for a server
    // that is really gone is invisible rather than a ghost card.
    // ponytail: those rows linger in the file until the server connects
    // again; prune them against `agent_mcp.json`'s catalog if that ever
    // shows up in `get_agent_mcp_tools`.
    for (server_name, rows) in &persisted.servers {
        if !server_tools.contains_key(server_name) {
            merged.servers.insert(server_name.clone(), rows.clone());
        }
    }

    merged
}

/// Load per-agent MCP tools config. Returns `None` when file missing;
/// errors when present but unparseable (no silent migration).
pub fn load_agent_mcp_tools_config(work_dir: &Path) -> Result<Option<AgentMcpToolsConfig>, String> {
    let path = mcp_tools_config_path(work_dir);
    if !path.exists() {
        return Ok(None);
    }

    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

    let cfg: AgentMcpToolsConfig = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "Failed to parse {} as AgentMcpToolsConfig (delete the file if it predates the current schema): {}",
            path.display(),
            e
        )
    })?;

    tracing::info!(
        work_dir = %work_dir.display(),
        server_count = cfg.servers.len(),
        "Loaded agent MCP tools config from workspace"
    );
    Ok(Some(cfg))
}

/// Save the full per-agent MCP tools config (atomic write-tmp-rename).
pub fn save_agent_mcp_tools_config(
    work_dir: &Path,
    cfg: &AgentMcpToolsConfig,
) -> Result<(), String> {
    let config_dir = work_dir.join("config");
    std::fs::create_dir_all(&config_dir).map_err(|e| {
        format!(
            "Failed to create config dir {}: {}",
            config_dir.display(),
            e
        )
    })?;

    let path = mcp_tools_config_path(work_dir);
    let tmp_path = path.with_extension("tmp");

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize agent MCP tools config: {}", e))?;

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
        server_count = cfg.servers.len(),
        "Saved agent MCP tools config to workspace"
    );
    Ok(())
}
