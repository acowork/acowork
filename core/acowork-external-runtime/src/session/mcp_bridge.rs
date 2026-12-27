//! Host MCP catalog → ACP `mcpServers` (ship plan W2.2).
//!
//! Sources (first hit wins):
//! 1. `{work_dir}/config/mcp_servers.json` — raw ACP array (or `{ "mcpServers": [...] }`)
//! 2. Active Host `agent_mcp.json` entries via Runtime config loader
//!
//! Profiles with `capabilities.mcp = false` always get `[]`.

use crate::profile::EngineProfile;
use acowork_core::protocol::{McpServerConfigDef, McpTransportDef};
use serde_json::{json, Value};
use std::path::Path;

/// Resolve ACP `mcpServers` for a profile open.
pub fn load_mcp_servers_for_profile(
    conversations_dir: &Path,
    profile: Option<&EngineProfile>,
) -> Vec<Value> {
    let Some(profile) = profile else {
        return Vec::new();
    };
    if !profile.manifest.capabilities.mcp {
        return Vec::new();
    }
    let work_dir = conversations_dir
        .parent()
        .unwrap_or(conversations_dir);
    load_mcp_servers(work_dir)
}

/// Load ACP-shaped MCP server objects from Host work_dir.
pub fn load_mcp_servers(work_dir: &Path) -> Vec<Value> {
    if let Some(raw) = read_config_mcp_servers(work_dir) {
        return raw;
    }
    load_from_agent_mcp(work_dir)
}

fn read_config_mcp_servers(work_dir: &Path) -> Option<Vec<Value>> {
    let path = work_dir.join("config").join("mcp_servers.json");
    let text = std::fs::read_to_string(&path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let arr = match value {
        Value::Array(a) => a,
        Value::Object(ref o) => o
            .get("mcpServers")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default(),
        _ => return None,
    };
    Some(arr.into_iter().filter(|v| v.is_object()).collect())
}

fn load_from_agent_mcp(work_dir: &Path) -> Vec<Value> {
    // Prefer Runtime's active merged list when present (same file Host Tools panel uses).
    let configs =
        acowork_runtime::middleware::domain::agent::config::load_active_mcp_configs(work_dir);
    configs.iter().filter_map(host_mcp_to_acp).collect()
}

fn host_mcp_to_acp(def: &McpServerConfigDef) -> Option<Value> {
    if def.name.trim().is_empty() {
        return None;
    }
    match def.transport {
        McpTransportDef::Stdio => {
            if def.command.trim().is_empty() {
                return None;
            }
            let mut obj = json!({
                "name": def.name,
                "command": def.command,
                "args": def.args,
            });
            if !def.env.is_empty() {
                obj["env"] = json!(def.env);
            }
            Some(obj)
        }
        McpTransportDef::Http | McpTransportDef::Sse => {
            let url = def.url.as_deref()?.trim();
            if url.is_empty() {
                return None;
            }
            let kind = match def.transport {
                McpTransportDef::Sse => "sse",
                _ => "http",
            };
            let mut obj = json!({
                "name": def.name,
                "type": kind,
                "url": url,
            });
            if !def.headers.is_empty() {
                obj["headers"] = json!(def.headers);
            }
            Some(obj)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tempfile::TempDir;

    #[test]
    fn config_file_wins() {
        let tmp = TempDir::new().unwrap();
        let cfg = tmp.path().join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("mcp_servers.json"),
            r#"[{"name":"from-file","command":"echo","args":["hi"]}]"#,
        )
        .unwrap();
        let got = load_mcp_servers(tmp.path());
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["name"], "from-file");
    }

    #[test]
    fn host_stdio_maps() {
        let def = McpServerConfigDef {
            name: "ctx".into(),
            command: "npx".into(),
            args: vec!["-y".into(), "ctx".into()],
            env: HashMap::from([("K".into(), "V".into())]),
            ..Default::default()
        };
        let v = host_mcp_to_acp(&def).unwrap();
        assert_eq!(v["name"], "ctx");
        assert_eq!(v["command"], "npx");
        assert_eq!(v["env"]["K"], "V");
    }

    #[test]
    fn caps_off_returns_empty() {
        let tmp = TempDir::new().unwrap();
        let cfg = tmp.path().join("config");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("mcp_servers.json"),
            r#"[{"name":"x","command":"echo"}]"#,
        )
        .unwrap();
        // conversations_dir = work_dir/conversations
        let conv = tmp.path().join("conversations");
        std::fs::create_dir_all(&conv).unwrap();
        // No profile → empty
        assert!(load_mcp_servers_for_profile(&conv, None).is_empty());
    }
}
