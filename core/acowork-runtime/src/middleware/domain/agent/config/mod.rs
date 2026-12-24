//! Per-agent runtime configuration persistence.
//!
//! Stores per-agent config (max_output_tokens, max_iterations,
//! temperature, system_prompt_override, shell_approval_threshold)
//! as JSON in `{work_dir}/config/agent_config.json`.
//!
//! Also stores per-agent MCP server config in `{work_dir}/config/agent_mcp.json`
//! (dual-list format: `catalog` from Gateway + `local` from agent-installed tools)
//!
//! Model selection is per-session (ADR-012), persisted in JSONL SessionMetadata.
//!
//! Split into focused sibling modules (runtime / mcp / tools / mcp_tools /
//! provider) without changing behaviour; this file owns the public surface
//! via re-exports so existing `crate::middleware::domain::agent::config::Foo`
//! paths keep compiling.

pub mod mcp;
pub mod mcp_tools;
pub mod provider;
pub mod runtime;
pub mod tools;

pub use mcp::{
    ActiveResolution, AgentMcpConfig, FIND_MATCH_LIMIT, FindKind, McpFindResult, McpMatch,
    McpMatchSource, activate_mcp_name, find_matches, load_active_mcp_configs,
    load_agent_mcp_config, project_recommended_mcp_servers, rank_and_cap, save_agent_mcp_config,
    save_agent_mcp_config_catalog,
};
#[allow(deprecated)]
pub use mcp::load_merged_mcp_configs;
pub use mcp_tools::{
    AgentMcpToolItem, AgentMcpToolsConfig, McpToolDescriptor, load_agent_mcp_tools_config,
    merge_mcp_tools_config, save_agent_mcp_tools_config, tool_enabled_in,
};
pub use provider::{
    load_agent_provider_config, save_agent_provider_config, save_agent_provider_config_from_available,
};
pub use runtime::{
    AgentConfig, AgentSessionDefaults, ChatAgentConfig, ChatRouterConfig, load_agent_config, save_agent_config,
    seed_agent_config_from_manifest, update_agent_config,
};
pub use tools::{
    AgentToolEntry, AgentToolsConfig, PROTECTED_TOOL_NAMES, all_enabled_tools_config,
    apply_builtin_tools_patch, ensure_tool_in_config, init_tools_config_from_manifest,
    is_protected_tool, load_agent_tools_config, merge_tools_config, remove_tool_from_config,
    save_agent_tools_config,
};

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::protocol::{McpServerConfigDef, McpTransportDef};
    use indexmap::IndexMap;

    // ── ChatRouterConfig (ADR-099) ────────────────────────────────────

    /// A disabled app is a legitimate platform state: it removes the server
    /// from `catalog` (what is reachable), and must **not** withdraw the
    /// user's intent for an agent (what was chosen). The two halves come back
    /// separately so the runtime can connect `effective` and the panel can
    /// explain `unavailable`.
    #[test]
    fn active_resolution_splits_intent_from_availability() {
        let mut cfg = AgentMcpConfig::default();
        cfg.catalog.push(mcp_stdio("workflow"));
        cfg.catalog.push(mcp_stdio("pm"));
        // `doc` was chosen while the doc app was enabled, then the app was
        // disabled and its catalog entry went away.
        cfg.active_names = Some(vec![
            "pm".to_string(),
            "doc".to_string(),
            "workflow".to_string(),
        ]);

        let res = cfg.active_resolution();
        assert_eq!(
            res.effective,
            vec!["pm".to_string(), "workflow".to_string()],
            "effective keeps the caller's order and only reachable servers"
        );
        assert_eq!(
            res.unavailable,
            vec!["doc".to_string()],
            "the intent for a disabled app is reported, not silently dropped"
        );
        // The connection set agrees with `effective` — one definition, two
        // readers. Order differs by construction (`effective` follows the
        // intent list, `active_merged` follows the catalog), so compare sets.
        let mut connected: Vec<String> = cfg.active_merged().into_iter().map(|s| s.name).collect();
        let mut effective = res.effective.clone();
        connected.sort();
        effective.sort();
        assert_eq!(connected, effective);
    }

    /// A file that never recorded a choice resolves to nothing active, and
    /// reports nothing unavailable — absence is not intent.
    #[test]
    fn active_resolution_of_an_unset_file_is_empty() {
        let mut cfg = AgentMcpConfig::default();
        cfg.catalog.push(mcp_stdio("pm"));
        let res = cfg.active_resolution();
        assert!(res.effective.is_empty());
        assert!(res.unavailable.is_empty());
    }

    fn mcp_stdio(name: &str) -> McpServerConfigDef {
        McpServerConfigDef {
            name: name.to_string(),
            display_name: None,
            transport: McpTransportDef::Stdio,
            url: None,
            command: "npx".to_string(),
            args: vec![],
            env: std::collections::HashMap::new(),
            headers: std::collections::HashMap::new(),
            tool_timeout_secs: None,
            install: None,
            required_secrets: vec![],
            origin: None,
        }
    }

    #[test]
    fn chat_router_config_defaults_are_the_design_values() {
        let cfg = ChatRouterConfig::default();
        assert!(cfg.is_enabled(), "the router is on unless explicitly disabled");
        assert_eq!(cfg.timeout_ms(), ChatRouterConfig::DEFAULT_TIMEOUT_MS);
        assert_eq!(
            cfg.history_max_tokens(),
            ChatRouterConfig::DEFAULT_HISTORY_MAX_TOKENS
        );
        assert_eq!(
            cfg.history_rows(),
            None,
            "no row ceiling unless the config asks for one"
        );
        assert_eq!(
            cfg.max_candidates(),
            ChatRouterConfig::DEFAULT_MAX_CANDIDATES
        );
        assert_eq!(
            cfg.max_output_tokens(),
            ChatRouterConfig::DEFAULT_MAX_OUTPUT_TOKENS
        );
    }

    #[test]
    fn chat_router_config_clamps_instead_of_drifting() {
        // A zero timeout and an empty history budget would make every turn
        // fall back; a 500-candidate prompt would be unaffordable. All three
        // clamp.
        let cfg = ChatRouterConfig {
            timeout_ms: Some(0),
            history_max_tokens: Some(1),
            history_window: Some(0),
            max_candidates: Some(0),
            max_output_tokens: Some(0),
            ..Default::default()
        };
        assert_eq!(cfg.timeout_ms(), 1_000);
        assert_eq!(cfg.history_max_tokens(), 1_000);
        assert_eq!(cfg.history_rows(), Some(1));
        assert_eq!(cfg.max_candidates(), 1);
        // Floor: a brief cannot be written at all below this, so the truncation
        // bug cannot be reintroduced by a hand-edited config.
        assert_eq!(cfg.max_output_tokens(), 1_024);

        let cfg = ChatRouterConfig {
            timeout_ms: Some(u64::MAX),
            history_max_tokens: Some(usize::MAX),
            history_window: Some(usize::MAX),
            max_candidates: Some(usize::MAX),
            max_output_tokens: Some(u32::MAX),
            ..Default::default()
        };
        assert_eq!(cfg.timeout_ms(), 300_000);
        assert_eq!(cfg.history_max_tokens(), 64_000);
        assert_eq!(cfg.history_rows(), Some(500));
        assert_eq!(cfg.max_candidates(), 50);
        assert_eq!(cfg.max_output_tokens(), 32_768);
    }

    #[test]
    fn chat_router_config_missing_block_means_defaults() {
        let cfg = AgentConfig::default();
        assert!(cfg.chat_router_config().is_enabled());
        assert!(cfg.chat_router.is_none());

        let cfg = AgentConfig {
            chat_router: Some(ChatRouterConfig {
                enabled: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!cfg.chat_router_config().is_enabled());
    }

    #[test]
    fn chat_agent_is_on_unless_switched_off() {
        // The whole ADR-135 §9 change rides on this gate (2026-12-25: default
        // flipped) — the switch survives only as the way back to the router.
        assert!(AgentConfig::default().chat_agent_enabled());
        let cfg = AgentConfig {
            chat_agent: Some(ChatAgentConfig {
                enabled: Some(false),
            }),
            ..Default::default()
        };
        assert!(!cfg.chat_agent_enabled());
    }

    // ── AgentMcpConfig struct ────────────────────────────────────────

    #[test]
    fn agent_mcp_config_default_empty() {
        let cfg = AgentMcpConfig::default();
        assert!(cfg.catalog.is_empty());
        assert!(cfg.local.is_empty());
        assert!(cfg.merged().is_empty());
        assert!(!cfg.contains_name("any"));
        assert!(!cfg.is_catalog("any"));
    }

    #[test]
    fn merged_combines_catalog_and_local() {
        let cfg = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "catalog-a".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "cmd-a".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "local-b".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "cmd-b".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };

        let merged = cfg.merged();
        assert_eq!(merged.len(), 2);
        let names: Vec<&str> = merged.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"catalog-a"));
        assert!(names.contains(&"local-b"));
    }

    #[test]
    fn local_overrides_catalog_by_name() {
        let cfg = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "dup-name".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "catalog-cmd".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "dup-name".into(),
                display_name: None,
                transport: McpTransportDef::Http,
                url: Some("http://local:8080".into()),
                command: "local-cmd".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };

        let merged = cfg.merged();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].name, "dup-name");
        assert_eq!(merged[0].command, "local-cmd");
    }

    #[test]
    fn contains_name_checks_both_lists() {
        let cfg = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "cat".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "x".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "loc".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "y".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };

        assert!(cfg.contains_name("cat"));
        assert!(cfg.contains_name("loc"));
        assert!(!cfg.contains_name("nonexistent"));
    }

    #[test]
    fn is_catalog_only_matches_catalog_list() {
        let cfg = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "cat".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "x".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "loc".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "y".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };

        assert!(cfg.is_catalog("cat"));
        assert!(!cfg.is_catalog("loc"));
        assert!(!cfg.is_catalog("nonexistent"));
    }

    // ── Serialize/Deserialize round-trip ──────────────────────────────

    #[test]
    fn serialize_deserialize_empty_agent_mcp_config() {
        let cfg = AgentMcpConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let restored: AgentMcpConfig = serde_json::from_str(&json).unwrap();
        assert!(restored.catalog.is_empty());
        assert!(restored.local.is_empty());
    }

    #[test]
    fn serialize_deserialize_full_agent_mcp_config() {
        let cfg = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "mcp1".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "/usr/bin/server".into(),
                args: vec!["--port".into(), "8080".into()],
                env: {
                    let mut m = std::collections::HashMap::new();
                    m.insert("KEY".into(), "val".into());
                    m
                },
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: Some(30),
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "local1".into(),
                display_name: None,
                transport: McpTransportDef::Sse,
                url: Some("http://example.com/sse".into()),
                command: "".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: {
                    let mut m = std::collections::HashMap::new();
                    m.insert("Auth".into(), "Bearer x".into());
                    m
                },
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };

        let json = serde_json::to_string(&cfg).unwrap();
        let restored: AgentMcpConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(restored.catalog.len(), 1);
        assert_eq!(restored.catalog[0].name, "mcp1");
        assert_eq!(restored.catalog[0].tool_timeout_secs, Some(30));
        assert_eq!(restored.local.len(), 1);
        assert_eq!(restored.local[0].name, "local1");
        assert!(matches!(restored.local[0].transport, McpTransportDef::Sse));
    }

    // ── Backward compat migration ────────────────────────────────────

    #[test]
    fn backward_migration_old_flat_format() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        let old_json = serde_json::json!([{
            "name": "old-server",
            "transport": "stdio",
            "command": "cmd",
            "args": []
        }]);
        let mcp_path = config_dir.join("agent_mcp.json");
        std::fs::write(&mcp_path, serde_json::to_string(&old_json).unwrap()).unwrap();

        let loaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.catalog.len(), 1);
        assert_eq!(loaded.catalog[0].name, "old-server");
        assert!(loaded.local.is_empty());

        let raw = std::fs::read_to_string(&mcp_path).unwrap();
        assert!(raw.contains("\"catalog\""));
        // Note: local may be absent when empty (skip_serializing_if)
    }

    // ── save_catalog preserves local ─────────────────────────────────

    #[test]
    fn save_catalog_preserves_local() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        let initial = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "orig-cat".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "cat-cmd".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![McpServerConfigDef {
                name: "orig-loc".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "loc-cmd".into(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],

            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &initial).unwrap();

        let new_catalog = vec![McpServerConfigDef {
            name: "new-cat".into(),
            display_name: None,
            transport: McpTransportDef::Stdio,
            url: None,
            command: "new-cmd".into(),
            args: vec![],
            env: std::collections::HashMap::new(),
            headers: std::collections::HashMap::new(),
            tool_timeout_secs: None,
            install: None,
            required_secrets: vec![],
            origin: None,
        }];
        save_agent_mcp_config_catalog(dir.path(), &new_catalog).unwrap();

        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(reloaded.catalog.len(), 1);
        assert_eq!(reloaded.catalog[0].name, "new-cat");
        assert_eq!(reloaded.local.len(), 1);
        assert_eq!(reloaded.local[0].name, "orig-loc");
    }

    /// Regression: Gateway pushes catalog on every restart (retained
    /// `acowork/global/mcps`). `save_agent_mcp_config_catalog` is invoked
    /// from the Runtime MQTT poll loop in response. The function MUST
    /// preserve the user's `active_names` selection (Tools panel
    /// checkboxes), not reset it. Otherwise every Gateway restart
    /// silently clears the user's MCP activation state.
    ///
    /// History: the original implementation set `active_names = None`
    /// unconditionally, which is exactly the regression this test guards
    /// against. See `mqtt/client.rs` poll loop for the call site.
    #[test]
    fn save_catalog_preserves_active_names() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // User has previously activated context7 in the Tools panel.
        let initial = AgentMcpConfig {
            catalog: vec![McpServerConfigDef {
                name: "context7".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "npx".into(),
                args: vec!["-y".into(), "@upstash/context7-mcp".into()],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            }],
            local: vec![],
            active_names: Some(vec!["context7".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &initial).unwrap();

        // Gateway republishes catalog with a new tool added.
        let new_catalog = vec![
            McpServerConfigDef {
                name: "context7".into(),
                display_name: None,
                transport: McpTransportDef::Stdio,
                url: None,
                command: "npx".into(),
                args: vec!["-y".into(), "@upstash/context7-mcp".into()],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            },
            McpServerConfigDef {
                name: "new-mcp".into(),
                display_name: None,
                transport: McpTransportDef::Http,
                url: Some("http://example.com".into()),
                command: String::new(),
                args: vec![],
                env: std::collections::HashMap::new(),
                headers: std::collections::HashMap::new(),
                tool_timeout_secs: None,
                install: None,
                required_secrets: vec![],
                origin: None,
            },
        ];
        save_agent_mcp_config_catalog(dir.path(), &new_catalog).unwrap();

        // After sync: catalog replaced, but active_names survives.
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(reloaded.catalog.len(), 2);
        assert_eq!(reloaded.catalog[1].name, "new-mcp");
        assert_eq!(
            reloaded.active_names,
            Some(vec!["context7".into()]),
            "active_names must survive a catalog sync (Gateway restart would otherwise wipe user MCP selection)"
        );
    }

    #[test]
    #[allow(deprecated)] // exercising the deprecated loader explicitly
    fn load_merged_mcp_configs_returns_empty_when_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let merged = load_merged_mcp_configs(dir.path());
        assert!(merged.is_empty());
    }

    // ── Activation policy: no platform default-on; package-declared
    // hosted servers auto-activate once (manifest `auto_activate`).
    //
    // `pm` used to be default-active for every fresh agent (design §6.1 /
    // T3-4). That platform default is gone: activation intent now comes
    // from the package declaration (`[[mcp_servers]] hosted = "x",
    // auto_activate = true`) and is applied exactly once per server, so a
    // user who unticks it is never re-enabled by a later catalog push.

    #[test]
    fn save_catalog_does_not_default_activate_pm() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // Fresh agent: pm injected, nothing declared, active_names unset.
        let catalog = vec![mcp_def("playwright"), mcp_def("pm")];
        save_agent_mcp_config_catalog(dir.path(), &catalog).unwrap();

        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(
            reloaded.active_names, None,
            "no platform default-on any more — pm is a recommendation like any other"
        );
    }

    #[test]
    fn save_catalog_auto_activates_declared_hosted_once() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // Package declares the deckcraft app MCP with auto_activate.
        let initial = AgentMcpConfig {
            catalog: Vec::new(),
            local: vec![],
            active_names: None,
            recommended: vec![acowork_core::manifest::McpServerDecl {
                hosted: Some("deckcraft".to_string()),
                auto_activate: true,
                ..Default::default()
            }],
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &initial).unwrap();

        // App installed → catalog push carries the server → activated once.
        save_agent_mcp_config_catalog(dir.path(), &[mcp_def("deckcraft"), mcp_def("pm")]).unwrap();
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(reloaded.active_names, Some(vec!["deckcraft".to_string()]));
        assert_eq!(reloaded.auto_activated, vec!["deckcraft".to_string()]);

        // User unticks it in the Tools panel.
        let mut off = reloaded.clone();
        off.active_names = Some(vec![]);
        save_agent_mcp_config(dir.path(), &off).unwrap();

        // A later push (Gateway restart, app reinstall) must NOT re-enable.
        save_agent_mcp_config_catalog(dir.path(), &[mcp_def("deckcraft"), mcp_def("pm")]).unwrap();
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(
            reloaded.active_names,
            Some(vec![]),
            "the user's removal is the more recent intent; auto-activation is one-shot"
        );
    }

    #[test]
    fn auto_activate_skips_server_absent_from_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // Declared but the app is not installed: stays a recommendation.
        let manifest = acowork_core::manifest::AgentManifest::from_toml(
            r#"
agent_id = "com.acowork.deckcraft"
version = "1.0.0"
name = "DeckCraft"
description = "d"
author = "a"
runtime_version = "0.1.0"

[[mcp_servers]]
hosted = "deckcraft"
auto_activate = true
"#,
        )
        .unwrap();
        let empty_catalog_dir = dir.path();
        project_recommended_mcp_servers(empty_catalog_dir, &manifest).unwrap();
        let reloaded = load_agent_mcp_config(empty_catalog_dir).unwrap().unwrap();
        assert_eq!(reloaded.active_names, None);
        assert!(reloaded.auto_activated.is_empty());
        assert_eq!(reloaded.recommended.len(), 1);
    }

    #[test]
    fn projection_applies_auto_activation_when_catalog_preexists() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();

        // Order flipped: catalog already pushed (app installed first),
        // then the package projects its declaration at startup.
        save_agent_mcp_config_catalog(dir.path(), &[mcp_def("deckcraft")]).unwrap();
        let manifest = acowork_core::manifest::AgentManifest::from_toml(
            r#"
agent_id = "com.acowork.deckcraft"
version = "1.0.0"
name = "DeckCraft"
description = "d"
author = "a"
runtime_version = "0.1.0"

[[mcp_servers]]
hosted = "deckcraft"
auto_activate = true
"#,
        )
        .unwrap();
        assert!(project_recommended_mcp_servers(dir.path(), &manifest).unwrap());
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(reloaded.active_names, Some(vec!["deckcraft".to_string()]));
        assert_eq!(reloaded.auto_activated, vec!["deckcraft".to_string()]);
    }

    #[test]
    fn save_catalog_does_not_clobber_user_turning_pm_off() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // User explicitly toggled EVERYTHING off (active_names = Some([])).
        let initial = AgentMcpConfig {
            catalog: vec![mcp_def("pm")],
            local: vec![],
            active_names: Some(vec![]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &initial).unwrap();

        // Next catalog push must NOT re-activate pm.
        save_agent_mcp_config_catalog(dir.path(), &[mcp_def("pm")]).unwrap();
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(
            reloaded.active_names,
            Some(vec![]),
            "a user who turned pm off must stay off across catalog pushes"
        );
    }

    #[test]
    fn save_catalog_no_default_when_no_system_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();

        // No system-injected MCP → active_names stays None (opt-in).
        save_agent_mcp_config_catalog(dir.path(), &[mcp_def("playwright")]).unwrap();
        let reloaded = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(reloaded.active_names, None);
    }

    // ── mcp_install default-on (local MCPs) ─────────────────────────

    #[test]
    fn activate_mcp_name_initializes_and_dedupes() {
        // Unset → initializes to Some([name]).
        let mut active = None;
        crate::middleware::domain::agent::config::activate_mcp_name(&mut active, "docling");
        assert_eq!(active, Some(vec!["docling".to_string()]));

        // Already present → no duplicate.
        crate::middleware::domain::agent::config::activate_mcp_name(&mut active, "docling");
        assert_eq!(active, Some(vec!["docling".to_string()]));

        // Second name appends; existing choice preserved.
        crate::middleware::domain::agent::config::activate_mcp_name(&mut active, "pm");
        assert_eq!(active, Some(vec!["docling".to_string(), "pm".to_string()]));

        // User explicitly turned everything off → a fresh install still
        // activates (installing implies intent to use).
        let mut off = Some(vec![]);
        crate::middleware::domain::agent::config::activate_mcp_name(&mut off, "docling");
        assert_eq!(off, Some(vec!["docling".to_string()]));
    }

    // ── Bug 1 regression suite (MCP active_merged) ───────────────────
    //
    // These pin the semantics of `AgentMcpConfig::active_merged()` and
    // `load_active_mcp_configs()` so the user-toggles-active-but-runtime-
    // connects-all bug cannot recur. Any future change that breaks these
    // is by definition a regression.

    fn mcp_def(name: &str) -> McpServerConfigDef {
        McpServerConfigDef {
            name: name.to_string(),
            display_name: None,
            transport: McpTransportDef::Stdio,
            url: None,
            command: "npx".to_string(),
            args: vec![],
            env: std::collections::HashMap::new(),
            headers: std::collections::HashMap::new(),
            tool_timeout_secs: None,
            install: None,
            required_secrets: vec![],
            origin: None,
        }
    }

    #[test]
    fn active_merged_returns_only_user_selected_entries() {
        // User toggled context7 ON, playwright OFF in the Tools panel.
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("playwright"), mcp_def("context7")],
            local: vec![],
            active_names: Some(vec!["context7".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        let active = cfg.active_merged();
        assert_eq!(active.len(), 1, "only context7 should be active");
        assert_eq!(active[0].name, "context7");
    }

    #[test]
    fn active_merged_empty_when_user_unchecked_all() {
        // User explicitly unchecked every catalog item — the "no MCP
        // active" state surfaced in Bug 1. Result MUST be empty so the
        // startup auto-connect path connects nothing.
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("playwright"), mcp_def("context7")],
            local: vec![],
            active_names: Some(vec![]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        assert!(cfg.active_merged().is_empty());
    }

    #[test]
    fn active_merged_empty_when_active_names_field_missing() {
        // Legacy file without `active_names` field (e.g. pre-ADR-? save).
        // `active_server_names()` returns [] for None, so we must
        // connect nothing — opt-in semantics for MCP.
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("playwright"), mcp_def("context7")],
            local: vec![],
            active_names: None,
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        assert!(
            cfg.active_merged().is_empty(),
            "legacy file (no active_names) must default to no servers active"
        );
    }

    #[test]
    fn active_merged_local_overrides_catalog_for_same_name() {
        // Local entry shadows catalog entry with the same name and must
        // remain active even if user listed only the catalog name.
        // (active_names is a name set, not a {catalog,local} pair.)
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("context7")],
            local: vec![{
                let mut d = mcp_def("context7");
                d.command = "local-context7".to_string();
                d
            }],
            active_names: Some(vec!["context7".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        let active = cfg.active_merged();
        assert_eq!(active.len(), 1);
        assert_eq!(
            active[0].command, "local-context7",
            "local must shadow catalog"
        );
    }

    #[test]
    fn active_merged_drops_unknown_active_names() {
        // If a stale `active_names` references a catalog entry that no
        // longer exists (e.g. catalog push removed it), active_merged
        // must silently skip it — not panic, not include garbage.
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("context7")],
            local: vec![],
            active_names: Some(vec!["context7".into(), "ghost_mcp".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        let active = cfg.active_merged();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].name, "context7");
    }

    #[test]
    fn load_active_mcp_configs_honors_active_names() {
        // End-to-end: write a config file where the user has unchecked
        // every catalog MCP, then verify the loader returns the empty
        // list. This is the exact Bug 1 repro path.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("playwright"), mcp_def("context7")],
            local: vec![],
            active_names: Some(vec![]), // user unchecked all
            recommended: Vec::new(),
            dismissed: Vec::new(), // user unchecked all
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &cfg).unwrap();

        let active = load_active_mcp_configs(dir.path());
        assert!(
            active.is_empty(),
            "Bug 1 regression: load_active_mcp_configs returned {:?}",
            active.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }

    // ── AgentConfig context_window serialization (ADR-026) ────────────

    #[test]
    fn agent_config_context_window_round_trip() {
        let cfg = AgentConfig {
            context_window: Some(150_000),
            ..AgentConfig::default()
        };
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(
            json.contains("context_window"),
            "JSON should contain context_window: {}",
            json
        );

        let restored: AgentConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.context_window, Some(150_000));
    }

    #[test]
    fn agent_config_context_window_none_omitted() {
        let cfg = AgentConfig::default();
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(
            !json.contains("context_window"),
            "context_window=None should be omitted from JSON: {}",
            json
        );
    }

    #[test]
    fn agent_config_context_window_zero_preserved() {
        // 0 is invalid at resolution (ADR-074 §6 → layer skipped) but must
        // still round-trip on disk: existing files are not repaired (ADR-074
        // §9), only the chain ignores them.
        let cfg = AgentConfig {
            context_window: Some(0),
            ..AgentConfig::default()
        };
        let json = serde_json::to_string_pretty(&cfg).unwrap();
        assert!(
            json.contains("context_window"),
            "context_window=0 should be serialized: {}",
            json
        );

        let restored: AgentConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.context_window, Some(0));
    }

    #[test]
    fn agent_config_context_window_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = AgentConfig {
            context_window: Some(200_000),
            temperature: Some(0.5),
            ..AgentConfig::default()
        };
        save_agent_config(dir.path(), &cfg).unwrap();

        let loaded = load_agent_config(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.context_window, Some(200_000));
        assert_eq!(loaded.temperature, Some(0.5));
    }

    // ── AgentToolsConfig (ADR-029) ────────────────────────────────────

    fn sample_tools() -> Vec<String> {
        vec![
            "memory_recall".to_string(),
            "memory_store".to_string(),
            "http_request".to_string(),
            "web_fetch".to_string(),
            "shell".to_string(),
        ]
    }

    #[test]
    fn agent_tools_config_default_empty() {
        let cfg = AgentToolsConfig::default();
        assert!(cfg.tools.is_empty());
    }

    #[test]
    fn agent_tools_config_serialize_round_trip() {
        let cfg = AgentToolsConfig {
            tools: vec![
                AgentToolEntry::new("memory_recall", true),
                AgentToolEntry::new("http_request", false),
            ],
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let restored: AgentToolsConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.tools.len(), 2);
        assert_eq!(restored.tools[0].name, "memory_recall");
        assert!(restored.tools[0].enabled);
        assert!(!restored.tools[1].enabled);
    }

    #[test]
    fn agent_tool_entry_missing_enabled_defaults_to_true() {
        // Backward-compatible: a stripped entry (`{"name":"x"}`) must
        // deserialize to enabled=true, not the Rust default false.
        let json = r#"[{"name": "memory_recall"}]"#;
        let restored: Vec<AgentToolEntry> = serde_json::from_str(json).unwrap();
        assert_eq!(restored.len(), 1);
        assert!(
            restored[0].enabled,
            "missing enabled should default to true"
        );
    }

    #[test]
    fn merge_tools_config_preserves_persisted_state() {
        let code = sample_tools();
        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("http_request", false),
            AgentToolEntry::new("removed_tool", true), // should be dropped
        ];
        let merged = merge_tools_config(&code, &persisted);
        let map: std::collections::HashMap<String, bool> =
            merged.iter().map(|e| (e.name.clone(), e.enabled)).collect();
        assert_eq!(merged.len(), 5, "removed_tool must not appear in merge");
        assert!(map["memory_recall"]);
        assert!(!map["http_request"], "persisted false preserved");
        // Tools missing from persisted file are disabled (opt-in)
        assert!(
            !map["memory_store"],
            "missing in persisted → disabled (opt-in)"
        );
        assert!(
            !map["web_fetch"],
            "missing in persisted → disabled (opt-in)"
        );
        assert!(!map["shell"], "missing in persisted → disabled (opt-in)");
        assert!(!map.contains_key("removed_tool"));
    }

    #[test]
    fn merge_tools_config_preserves_conditionally_registered_tool() {
        // Regression for the "tool comes back enabled after restart"
        // report: `rag_query` is conditionally registered — it is absent
        // from the code registry at boot (its manifest `type = "rag"`
        // entry is resolved after startup). A persisted `enabled=false`
        // must survive the merge + write-back, or the user's choice is
        // erased and the tool is re-added enabled when it is registered.
        let code = sample_tools(); // does NOT include "rag_query"
        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("rag_query", false), // user explicitly disabled it
        ];
        let merged = merge_tools_config(&code, &persisted);
        let entry = merged.iter().find(|e| e.name == "rag_query");
        assert!(
            entry.is_some(),
            "conditionally-registered tool must survive the merge; got: {:?}",
            merged.iter().map(|e| e.name.as_str()).collect::<Vec<_>>()
        );
        assert!(
            !entry.unwrap().enabled,
            "persisted disabled flag must be preserved for rag_query"
        );
    }

    #[test]
    fn merge_tools_config_conditionally_registered_tool_in_code_uses_persisted() {
        // When `rag_query` IS registered this boot (manifest declared a
        // RAG tool entry), it must follow the persisted flag like any
        // other tool — and must not be duplicated by the conditional
        // preservation pass.
        let mut code = sample_tools();
        code.push("rag_query".to_string());
        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("rag_query", false),
        ];
        let merged = merge_tools_config(&code, &persisted);
        let entries: Vec<&AgentToolEntry> =
            merged.iter().filter(|e| e.name == "rag_query").collect();
        assert_eq!(entries.len(), 1, "rag_query must appear exactly once");
        assert!(!entries[0].enabled, "persisted disabled flag preserved");
    }

    #[test]
    fn merge_tools_config_drops_retired_codebase_entry() {
        // `codebase` is temporarily unregistered (see
        // `tools::builtin::CONDITIONALLY_REGISTERED_TOOL_NAMES`). A row
        // left over in an existing `agent_tools.json` is no longer a
        // conditionally-registered tool, so the merge must drop it and the
        // startup write-back must clear it — otherwise the Tools panel
        // would keep rendering a toggle for a tool that cannot be called.
        let code = sample_tools();
        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("codebase", true), // stale row from before
        ];
        let merged = merge_tools_config(&code, &persisted);
        assert!(
            merged.iter().all(|e| e.name != "codebase"),
            "retired codebase row must be dropped; got: {:?}",
            merged.iter().map(|e| e.name.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn merge_tools_config_still_drops_unknown_removed_tool() {
        // A genuinely-removed tool (not in the code registry and not a
        // known conditionally-registered name) must still be dropped —
        // the conditional preservation must not resurrect arbitrary names.
        let code = sample_tools();
        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("obsolete_tool", true), // removed by upgrade
        ];
        let merged = merge_tools_config(&code, &persisted);
        assert!(
            merged.iter().all(|e| e.name != "obsolete_tool"),
            "unknown removed tool must still be dropped"
        );
    }

    #[test]
    fn merge_tools_config_new_tool_defaults_disabled() {
        // Simulate a Runtime upgrade that introduced a new tool
        // `brand_new_tool` to the code registry. The persisted file
        // has no knowledge of it.
        let mut code = sample_tools();
        code.push("brand_new_tool".to_string());

        let persisted = vec![
            AgentToolEntry::new("memory_recall", true),
            AgentToolEntry::new("memory_store", true),
            AgentToolEntry::new("http_request", true),
            AgentToolEntry::new("web_fetch", true),
            AgentToolEntry::new("shell", true),
        ];
        // New tools default to disabled (opt-in: need explicit
        // enablement via manifest or frontend).
        let merged = merge_tools_config(&code, &persisted);
        let entry = merged.iter().find(|e| e.name == "brand_new_tool").unwrap();
        assert!(
            !entry.enabled,
            "new tool default must be disabled (opt-in): got enabled={}",
            entry.enabled
        );
        // Existing tools should preserve their persisted state.
        let memory_recall = merged.iter().find(|e| e.name == "memory_recall").unwrap();
        assert!(memory_recall.enabled);
    }

    #[test]
    fn init_tools_config_from_manifest_enables_listed_only() {
        let code = sample_tools();
        let manifest_tools = vec!["memory_recall".to_string(), "shell".to_string()];
        let cfg = init_tools_config_from_manifest(&code, &manifest_tools);
        let map: std::collections::HashMap<String, bool> =
            cfg.iter().map(|e| (e.name.clone(), e.enabled)).collect();
        assert!(map["memory_recall"]);
        assert!(map["shell"]);
        assert!(!map["memory_store"], "not in manifest → disabled");
        assert!(!map["http_request"]);
        assert!(!map["web_fetch"]);
    }

    #[test]
    fn init_tools_config_empty_manifest_disables_all() {
        let code = sample_tools();
        let cfg = init_tools_config_from_manifest(&code, &[]);
        assert!(cfg.iter().all(|e| !e.enabled));
    }

    #[test]
    fn all_enabled_tools_config_enables_everything() {
        let code = sample_tools();
        let cfg = all_enabled_tools_config(&code);
        assert_eq!(cfg.len(), code.len());
        assert!(cfg.iter().all(|e| e.enabled));
    }

    // ── AgentMcpToolsConfig (ADR-069) ─────────────────────────────────
    //
    // Tests for the flat per-tool allowlist model. The wire format is
    // `servers: { name -> [{name, enabled, description}] }` and the
    // `merge_mcp_tools_config` function reconciles persisted choices
    // with the live `tools/list` from each connected MCP server.

    /// Default config has no servers.
    #[test]
    fn agent_mcp_tools_config_default_is_empty() {
        let cfg = AgentMcpToolsConfig::default();
        assert!(cfg.servers.is_empty());
    }

    /// JSON round-trip preserves the flat per-tool entries exactly,
    /// including `description` when present and absence when None.
    #[test]
    fn agent_mcp_tools_config_round_trip_preserves_flat_items() {
        let mut cfg = AgentMcpToolsConfig::default();
        cfg.servers.insert(
            "pm".to_string(),
            vec![
                AgentMcpToolItem::with_description(
                    "pm_claim_task",
                    true,
                    Some("Claim a pending task".into()),
                ),
                AgentMcpToolItem::new("pm_submit_task", true),
                AgentMcpToolItem::new("pm_list_projects", false),
            ],
        );
        let json = serde_json::to_string(&cfg).unwrap();
        let restored: AgentMcpToolsConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.servers.len(), 1);
        let pm = restored.servers.get("pm").unwrap();
        assert_eq!(pm.len(), 3);
        assert_eq!(pm[0].name, "pm_claim_task");
        assert!(pm[0].enabled);
        assert_eq!(pm[0].description.as_deref(), Some("Claim a pending task"));
        assert_eq!(pm[1].name, "pm_submit_task");
        assert!(pm[1].enabled);
        assert!(pm[1].description.is_none());
        assert_eq!(pm[2].name, "pm_list_projects");
        assert!(!pm[2].enabled);
    }

    /// `description` is `skip_serializing_if = "Option::is_none"`, so a
    /// tool row with no description does not add the field to JSON.
    #[test]
    fn agent_mcp_tool_item_omits_description_when_none() {
        let item = AgentMcpToolItem::new("pm_claim_task", true);
        let json = serde_json::to_string(&item).unwrap();
        assert!(!json.contains("description"));
    }

    /// `tool_enabled_in` returns `Some(enabled)` for known tools,
    /// `None` for absent ones — no tri-state gymnastics.
    #[test]
    fn tool_enabled_in_returns_flag_when_present_none_when_absent() {
        let items = vec![
            AgentMcpToolItem::new("pm_claim_task", true),
            AgentMcpToolItem::new("pm_submit_task", false),
        ];
        assert_eq!(tool_enabled_in(&items, "pm_claim_task"), Some(true));
        assert_eq!(tool_enabled_in(&items, "pm_submit_task"), Some(false));
        assert_eq!(tool_enabled_in(&items, "pm_list_projects"), None);
    }

    /// ADR-104: with an empty persisted config, the package-declared
    /// `[[mcp_servers]].tools` whitelist decides which of the 9 tools a
    /// server advertises start enabled; `description` comes from the live
    /// `tools/list`. This replaces the old hardcoded
    /// `PM_DEFAULT_ENABLED_TOOLS`.
    #[test]
    fn merge_mcp_tools_config_seeds_from_declared_whitelist() {
        let persisted = AgentMcpToolsConfig::default();
        let names = [
            "pm_list_projects",
            "pm_get_project",
            "pm_create_project",
            "pm_list_tasks",
            "pm_get_task",
            "pm_create_task",
            "pm_update_task",
            "pm_claim_task",
            "pm_submit_task",
        ];
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        let defs: Vec<McpToolDescriptor> = names
            .iter()
            .map(|n| McpToolDescriptor {
                name: (*n).to_string(),
                description: Some(format!("desc for {}", n)),
            })
            .collect();
        server_tools.insert("pm".to_string(), defs);

        let mut recommended: IndexMap<String, Vec<String>> = IndexMap::new();
        recommended.insert(
            "pm".to_string(),
            ["pm_list_tasks", "pm_claim_task", "pm_submit_task", "pm_get_task"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &recommended);
        let pm = merged.servers.get("pm").unwrap();
        assert_eq!(pm.len(), 9);

        let enabled_names: std::collections::HashSet<&str> = pm
            .iter()
            .filter(|t| t.enabled)
            .map(|t| t.name.as_str())
            .collect();
        assert_eq!(
            enabled_names,
            std::collections::HashSet::from([
                "pm_list_tasks",
                "pm_claim_task",
                "pm_submit_task",
                "pm_get_task",
            ])
        );

        assert_eq!(
            pm.iter()
                .find(|t| t.name == "pm_claim_task")
                .unwrap()
                .description
                .as_deref(),
            Some("desc for pm_claim_task")
        );
    }

    /// Non-system-injected server with empty persisted -> all tools
    /// enabled (the "opt-out" baseline; the Tools panel can flip any
    /// of them to disabled afterwards).
    #[test]
    fn merge_mcp_tools_config_enables_all_for_non_system_servers() {
        let persisted = AgentMcpToolsConfig::default();
        let defs = vec![
            McpToolDescriptor {
                name: "search".into(),
                description: None,
            },
            McpToolDescriptor {
                name: "summarize".into(),
                description: None,
            },
        ];
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert("user-installed".to_string(), defs);

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        let rows = merged.servers.get("user-installed").unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|t| t.enabled));
    }

    /// Persisted choices win over defaults.
    #[test]
    fn merge_mcp_tools_config_preserves_user_choice_over_default() {
        let mut persisted = AgentMcpToolsConfig::default();
        persisted.servers.insert(
            "pm".to_string(),
            vec![
                AgentMcpToolItem::new("pm_claim_task", false), // user disabled
                AgentMcpToolItem::new("pm_create_project", true), // user enabled
            ],
        );
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "pm".to_string(),
            vec![
                McpToolDescriptor {
                    name: "pm_claim_task".into(),
                    description: Some("Claim".into()),
                },
                McpToolDescriptor {
                    name: "pm_create_project".into(),
                    description: Some("Create".into()),
                },
                McpToolDescriptor {
                    name: "pm_get_task".into(),
                    description: Some("Read one".into()),
                },
            ],
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        let pm = merged.servers.get("pm").unwrap();
        assert_eq!(pm.len(), 3);
        assert!(!tool_enabled_in(pm, "pm_claim_task").unwrap());
        assert!(tool_enabled_in(pm, "pm_create_project").unwrap());
        assert!(tool_enabled_in(pm, "pm_get_task").unwrap());
    }

    /// Description is always refreshed from the live `tools/list`.
    #[test]
    fn merge_mcp_tools_config_refreshes_description_from_registry() {
        let mut persisted = AgentMcpToolsConfig::default();
        persisted.servers.insert(
            "pm".to_string(),
            vec![AgentMcpToolItem::with_description(
                "pm_claim_task",
                true,
                Some("stale description from yesterday".into()),
            )],
        );
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "pm".to_string(),
            vec![McpToolDescriptor {
                name: "pm_claim_task".into(),
                description: Some("up-to-date description".into()),
            }],
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        let pm = merged.servers.get("pm").unwrap();
        assert_eq!(pm[0].description.as_deref(), Some("up-to-date description"));
    }

    /// Persisted rows whose `(server, tool)` pair is no longer in the
    /// live `tools/list` are dropped.
    #[test]
    fn merge_mcp_tools_config_drops_persisted_rows_no_longer_advertised() {
        let mut persisted = AgentMcpToolsConfig::default();
        persisted.servers.insert(
            "pm".to_string(),
            vec![
                AgentMcpToolItem::new("pm_claim_task", true),
                AgentMcpToolItem::new("pm_old_removed_tool", true),
            ],
        );
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "pm".to_string(),
            vec![McpToolDescriptor {
                name: "pm_claim_task".into(),
                description: None,
            }],
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        let pm = merged.servers.get("pm").unwrap();
        assert_eq!(pm.len(), 1);
        assert_eq!(pm[0].name, "pm_claim_task");
    }

    /// A server the pass could not connect keeps its persisted rows: the
    /// Gateway 503s hosted MCPs for the first second after boot, so the
    /// startup pass regularly sees one server. Erasing the others there lost
    /// the user's per-tool choices and the next pass rebuilt them from the
    /// defaults (every tool back on after a restart).
    #[test]
    fn merge_mcp_tools_config_keeps_servers_absent_from_registry() {
        let mut persisted = AgentMcpToolsConfig::default();
        persisted.servers.insert(
            "pm".to_string(),
            vec![AgentMcpToolItem::new("pm_claim_task", true)],
        );
        persisted.servers.insert(
            "doc".to_string(),
            vec![
                AgentMcpToolItem::new("doc_read", true),
                AgentMcpToolItem::new("doc_move", false),
            ],
        );
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "pm".to_string(),
            vec![McpToolDescriptor {
                name: "pm_claim_task".into(),
                description: None,
            }],
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        assert!(merged.servers.contains_key("pm"));
        assert_eq!(
            merged.servers.get("doc").cloned().unwrap_or_default(),
            vec![
                AgentMcpToolItem::new("doc_read", true),
                AgentMcpToolItem::new("doc_move", false),
            ],
            "a failed connect must not reset the user's per-tool choices"
        );

        // The next pass connects `doc` again: the user's flags still win over
        // the default ("no whitelist => everything on").
        let mut second_pass: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        second_pass.insert(
            "doc".to_string(),
            vec![
                McpToolDescriptor { name: "doc_read".into(), description: None },
                McpToolDescriptor { name: "doc_move".into(), description: None },
            ],
        );
        let merged = merge_mcp_tools_config(&merged, &second_pass, &IndexMap::new());
        let doc = merged.servers.get("doc").cloned().unwrap_or_default();
        assert_eq!(doc.len(), 2);
        assert!(doc[0].enabled);
        assert!(!doc[1].enabled, "doc_move must stay off after the reconnect");
    }

    /// Full persistence round-trip: merge -> save -> load.
    #[test]
    fn merge_mcp_tools_config_persists_and_loads_back() {
        let dir = tempfile::tempdir().unwrap();
        let persisted = AgentMcpToolsConfig::default();
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "pm".to_string(),
            vec![
                McpToolDescriptor {
                    name: "pm_claim_task".into(),
                    description: Some("Claim a pending task".into()),
                },
                McpToolDescriptor {
                    name: "pm_submit_task".into(),
                    description: None,
                },
            ],
        );
        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());
        save_agent_mcp_tools_config(dir.path(), &merged).unwrap();
        let loaded = load_agent_mcp_tools_config(dir.path())
            .unwrap()
            .expect("file was just created, must load");
        assert_eq!(loaded, merged);
    }

    /// ADR-069 follow-up: server ordering must be the iteration order
    /// of the `IndexMap` input, NOT alphabetical, NOT hash-random. The
    /// downstream `agent_mcp_tools.json` file is read back by the
    /// desktop Tools panel verbatim — if this order reshuffles on
    /// every reconcile (which `PUT /mcp-tools` triggers), toggling a
    /// single tool reshuffles the entire per-MCP-server tool list in
    /// the UI.
    ///
    /// This test pins the order end-to-end:
    ///   1. `merge_mcp_tools_config` output follows the IndexMap order
    ///   2. JSON round-trip preserves the order
    ///   3. `IndexMap::new()` + `.insert()` (the order the runtime
    ///      produces via `collect_server_tools_from_registry`) is the
    ///      source of truth — alphabetical name is NOT.
    #[test]
    fn merge_mcp_tools_config_preserves_indexmap_iteration_order() {
        let persisted = AgentMcpToolsConfig::default();
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        // Insert in an order that is NOT alphabetical — proves we
        // don't silently sort.
        server_tools.insert(
            "zeta".to_string(),
            vec![
                McpToolDescriptor {
                    name: "zeta_z".into(),
                    description: None,
                },
                McpToolDescriptor {
                    name: "zeta_a".into(),
                    description: None,
                },
            ],
        );
        server_tools.insert(
            "alpha".to_string(),
            vec![McpToolDescriptor {
                name: "alpha_b".into(),
                description: None,
            }],
        );
        server_tools.insert(
            "mu".to_string(),
            vec![McpToolDescriptor {
                name: "mu_x".into(),
                description: None,
            }],
        );

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &IndexMap::new());

        // 1. Server order = insertion order (zeta, alpha, mu) — not
        //    alphabetical (alpha, mu, zeta).
        let server_order: Vec<&String> = merged.servers.keys().collect();
        assert_eq!(
            server_order,
            vec![&"zeta".to_string(), &"alpha".to_string(), &"mu".to_string()],
            "merged.servers must follow IndexMap insertion order, not hash/alphabetical"
        );

        // 2. Per-server tool order = defs insertion order.
        assert_eq!(
            merged.servers["zeta"].iter().map(|t| &t.name).collect::<Vec<_>>(),
            vec!["zeta_z", "zeta_a"],
            "per-server tool order must follow defs insertion order"
        );
        assert_eq!(
            merged.servers["alpha"]
                .iter()
                .map(|t| &t.name)
                .collect::<Vec<_>>(),
            vec!["alpha_b"]
        );

        // 3. JSON round-trip preserves the order — guards against a
        //    future regression to HashMap (which would randomise).
        let json = serde_json::to_string(&merged).expect("serialize");
        let json_value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        let servers_obj = json_value["servers"].as_object().expect("servers object");
        let json_server_order: Vec<&String> = servers_obj.keys().collect();
        assert_eq!(
            json_server_order,
            vec![&"zeta".to_string(), &"alpha".to_string(), &"mu".to_string()],
            "JSON serialisation must preserve IndexMap order — HashMap would shuffle this"
        );

        let restored: AgentMcpToolsConfig =
            serde_json::from_str(&json).expect("round-trip deserialise");
        let restored_order: Vec<&String> = restored.servers.keys().collect();
        assert_eq!(
            restored_order,
            vec![&"zeta".to_string(), &"alpha".to_string(), &"mu".to_string()],
            "round-trip deserialise must preserve order"
        );
    }

    /// Missing file -> `Ok(None)`.
    #[test]
    fn load_agent_mcp_tools_config_missing_file_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load_agent_mcp_tools_config(dir.path()).unwrap();
        assert!(loaded.is_none());
    }

    /// Malformed JSON (e.g. a v1-shape file) surfaces as an error —
    /// no silent migration. Delete and let the next reconcile
    /// regenerate it.
    #[test]
    fn load_agent_mcp_tools_config_v1_shape_returns_error_no_silent_migration() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        let v1_payload = r#"{ "pm": { "enabled_tools": ["pm_claim_task"] } }"#;
        std::fs::write(config_dir.join("agent_mcp_tools.json"), v1_payload).unwrap();
        let result = load_agent_mcp_tools_config(dir.path());
        assert!(
            result.is_err(),
            "v1-shape file must not silently load as v2"
        );
    }

    // ── ADR-104: manifest → agent_config.json seeding ──────────────────

    fn decl_manifest(toml_body: &str) -> acowork_core::manifest::AgentManifest {
        acowork_core::manifest::AgentManifest::from_toml(&format!(
            r#"
agent_id = "com.test.seed"
version = "1.0.0"
name = "Seed"
description = "seed test"
author = "test"
runtime_version = "0.1.0"
{toml_body}
"#
        ))
        .expect("manifest should parse")
    }

    /// Empty file + manifest opinions => every declared knob lands.
    #[test]
    fn seed_from_manifest_fills_every_declared_field() {
        let manifest = decl_manifest(
            r#"[config]
temperature = 0.6
context_window = 128000
max_output_tokens = 16000
max_iterations = 80
compression_ratio_threshold = 0.75"#,
        );
        let mut cfg = AgentConfig::default();
        assert!(cfg.seed_from_manifest(&manifest.config_defaults()));

        assert_eq!(cfg.temperature, Some(0.6));
        assert_eq!(cfg.context_window, Some(128000));
        assert_eq!(cfg.max_output_tokens, Some(16000));
        assert_eq!(cfg.max_iterations, Some(80));
        assert_eq!(cfg.compression_ratio_threshold, Some(0.75));
    }

    /// A user value always wins — the invariant that makes the file the
    /// single source of truth.
    #[test]
    fn seed_from_manifest_never_overwrites_user_values() {
        let manifest = decl_manifest(
            r#"[config]
temperature = 0.6
context_window = 128000
max_output_tokens = 16000
max_iterations = 80"#,
        );
        let mut cfg = AgentConfig {
            temperature: Some(0.1),
            max_output_tokens: Some(999),
            max_iterations: Some(5),
            ..Default::default()
        };
        // context_window / compression_ratio_threshold are still empty.
        assert!(cfg.seed_from_manifest(&manifest.config_defaults()));

        assert_eq!(cfg.temperature, Some(0.1), "user temperature wins");
        assert_eq!(cfg.max_output_tokens, Some(999), "user cap wins");
        assert_eq!(cfg.max_iterations, Some(5), "user iteration cap wins");
        assert_eq!(cfg.context_window, Some(128000), "empty field is filled");
    }

    /// Idempotent: the second application reports "nothing changed", which
    /// is what keeps the startup path from re-writing the file every boot.
    #[test]
    fn seed_from_manifest_is_idempotent() {
        let manifest = decl_manifest("[config]\ntemperature = 0.4");
        let mut cfg = AgentConfig::default();
        assert!(cfg.seed_from_manifest(&manifest.config_defaults()));
        let snapshot = (
            cfg.temperature,
            cfg.context_window,
            cfg.max_output_tokens,
            cfg.max_iterations,
            cfg.compression_ratio_threshold,
        );
        assert!(!cfg.seed_from_manifest(&manifest.config_defaults()));
        assert_eq!(
            snapshot,
            (
                cfg.temperature,
                cfg.context_window,
                cfg.max_output_tokens,
                cfg.max_iterations,
                cfg.compression_ratio_threshold
            )
        );
    }

    /// A manifest with no `[config]` and no `[llm]` knobs seeds nothing.
    #[test]
    fn seed_from_manifest_no_opinion_changes_nothing() {
        let manifest = decl_manifest("");
        let mut cfg = AgentConfig::default();
        assert!(!cfg.seed_from_manifest(&manifest.config_defaults()));
        assert_eq!(cfg.temperature, None);
        assert_eq!(cfg.max_output_tokens, None);
    }

    /// Legacy `[llm]` keys still seed (migration path), and `[config]` wins
    /// when both are present.
    #[test]
    fn seed_from_manifest_reads_deprecated_llm_keys() {
        let manifest = decl_manifest(
            r#"[llm]
temperature = 0.2
context_window = 64000
max_tokens = 4096

[config]
temperature = 0.9"#,
        );
        let mut cfg = AgentConfig::default();
        assert!(cfg.seed_from_manifest(&manifest.config_defaults()));
        assert_eq!(cfg.temperature, Some(0.9));
        assert_eq!(cfg.context_window, Some(64000));
        assert_eq!(cfg.max_output_tokens, Some(4096));
    }

    #[test]
    fn seed_agent_config_from_manifest_persists_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = decl_manifest("[config]\ntemperature = 0.55\nmax_iterations = 33");

        assert!(seed_agent_config_from_manifest(dir.path(), &manifest).unwrap());
        let loaded = load_agent_config(dir.path()).unwrap().unwrap();
        assert_eq!(loaded.temperature, Some(0.55));
        assert_eq!(loaded.max_iterations, Some(33));

        // Second run: nothing to do, no write.
        assert!(!seed_agent_config_from_manifest(dir.path(), &manifest).unwrap());
    }

    #[test]
    fn seed_agent_config_from_manifest_skips_file_creation_without_opinion() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = decl_manifest("");
        assert!(!seed_agent_config_from_manifest(dir.path(), &manifest).unwrap());
        assert!(
            load_agent_config(dir.path()).unwrap().is_none(),
            "no manifest opinion => no file is created"
        );
    }

    // ── ADR-104: manifest → agent_mcp.json `recommended` projection ────

    #[test]
    fn project_recommended_writes_declarations_and_keeps_other_lists() {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = AgentMcpConfig {
            catalog: vec![mcp_def("context7")],
            local: vec![mcp_def("agent-installed")],
            active_names: Some(vec!["context7".into()]),
            recommended: Vec::new(),
            dismissed: Vec::new(),
            auto_activated: Vec::new(),
        };
        save_agent_mcp_config(dir.path(), &initial).unwrap();

        let manifest = decl_manifest(
            r#"[[mcp_servers]]
preset = "brave-search"
tools = ["brave_web_search"]

[[mcp_servers]]
hosted = "pm"
tools = ["pm_claim_task"]"#,
        );
        assert!(project_recommended_mcp_servers(dir.path(), &manifest).unwrap());

        let cfg = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(
            cfg.recommended
                .iter()
                .filter_map(|d| d.key())
                .collect::<Vec<_>>(),
            vec!["brave-search", "pm"]
        );
        // The three other lists keep their owners.
        assert_eq!(cfg.catalog.len(), 1);
        assert_eq!(cfg.local.len(), 1);
        assert_eq!(cfg.active_names, Some(vec!["context7".into()]));
        let expected = cfg.recommended.clone();
        initial.recommended = expected;
        assert_eq!(cfg.recommended, initial.recommended);
    }

    #[test]
    fn project_recommended_is_idempotent_and_refreshes_on_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let v1 = decl_manifest("[[mcp_servers]]\npreset = \"brave-search\"");
        assert!(project_recommended_mcp_servers(dir.path(), &v1).unwrap());
        assert!(
            !project_recommended_mcp_servers(dir.path(), &v1).unwrap(),
            "second projection of the same manifest must not write"
        );

        // Package upgrade drops the recommendation.
        let v2 = decl_manifest("");
        assert!(project_recommended_mcp_servers(dir.path(), &v2).unwrap());
        let cfg = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert!(cfg.recommended.is_empty());
    }

    #[test]
    fn project_recommended_drops_dismissals_of_undeclared_servers() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = decl_manifest("[[mcp_servers]]\npreset = \"brave-search\"");
        let cfg = AgentMcpConfig {
            dismissed: vec!["brave-search".into(), "ghost".into()],
            ..Default::default()
        };
        save_agent_mcp_config(dir.path(), &cfg).unwrap();

        assert!(project_recommended_mcp_servers(dir.path(), &manifest).unwrap());
        let cfg = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(
            cfg.dismissed,
            vec!["brave-search".to_string()],
            "a dismissal for a no-longer-declared server must be pruned, the live one kept"
        );
        assert!(cfg.is_dismissed("brave-search"));
        assert!(!cfg.is_dismissed("ghost"));
    }

    #[test]
    fn recommended_tools_map_skips_empty_whitelists() {
        let manifest = decl_manifest(
            r#"[[mcp_servers]]
preset = "brave-search"
tools = ["brave_web_search"]

[[mcp_servers]]
hosted = "pm""#,
        );
        let cfg = AgentMcpConfig {
            recommended: manifest.mcp_servers.clone(),
            ..Default::default()
        };
        let map = cfg.recommended_tools_map();
        assert_eq!(map.len(), 1, "an empty whitelist is 'no opinion'");
        assert_eq!(map["brave-search"], vec!["brave_web_search".to_string()]);
        assert!(cfg.recommendation("pm").is_some());
    }

    /// The whitelist is per server, and a server with no declared tools keeps
    /// the "everything on" baseline.
    #[test]
    fn merge_mcp_tools_config_applies_whitelist_per_server() {
        let persisted = AgentMcpToolsConfig::default();
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "brave-search".to_string(),
            vec![
                McpToolDescriptor {
                    name: "brave_web_search".into(),
                    description: None,
                },
                McpToolDescriptor {
                    name: "brave_news".into(),
                    description: None,
                },
            ],
        );
        server_tools.insert(
            "context7".to_string(),
            vec![McpToolDescriptor {
                name: "resolve-library-id".into(),
                description: None,
            }],
        );

        let mut recommended: IndexMap<String, Vec<String>> = IndexMap::new();
        recommended.insert("brave-search".to_string(), vec!["brave_web_search".into()]);

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &recommended);
        assert!(tool_enabled_in(&merged.servers["brave-search"], "brave_web_search").unwrap());
        assert!(
            !tool_enabled_in(&merged.servers["brave-search"], "brave_news").unwrap(),
            "a tool outside the declared whitelist starts disabled"
        );
        assert!(
            tool_enabled_in(&merged.servers["context7"], "resolve-library-id").unwrap(),
            "undeclared server keeps the everything-enabled baseline"
        );
    }

    /// A user's explicit choice still beats the package whitelist.
    #[test]
    fn merge_mcp_tools_config_user_choice_beats_whitelist() {
        let mut persisted = AgentMcpToolsConfig::default();
        persisted.servers.insert(
            "brave-search".to_string(),
            vec![
                AgentMcpToolItem::new("brave_web_search", false),
                AgentMcpToolItem::new("brave_news", true),
            ],
        );
        let mut server_tools: IndexMap<String, Vec<McpToolDescriptor>> = IndexMap::new();
        server_tools.insert(
            "brave-search".to_string(),
            vec![
                McpToolDescriptor {
                    name: "brave_web_search".into(),
                    description: None,
                },
                McpToolDescriptor {
                    name: "brave_news".into(),
                    description: None,
                },
            ],
        );
        let mut recommended: IndexMap<String, Vec<String>> = IndexMap::new();
        recommended.insert("brave-search".to_string(), vec!["brave_web_search".into()]);

        let merged = merge_mcp_tools_config(&persisted, &server_tools, &recommended);
        assert!(!tool_enabled_in(&merged.servers["brave-search"], "brave_web_search").unwrap());
        assert!(tool_enabled_in(&merged.servers["brave-search"], "brave_news").unwrap());
    }

    /// `agent_mcp.json` round-trips the new fields, and a file written
    /// before ADR-104 (no `recommended` / `dismissed` keys) still loads.
    #[test]
    fn agent_mcp_config_recommended_round_trip_and_legacy_load() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = decl_manifest(
            "[[mcp_servers]]\npreset = \"brave-search\"\ntools = [\"brave_web_search\"]",
        );
        let cfg = AgentMcpConfig {
            recommended: manifest.mcp_servers.clone(),
            dismissed: vec!["brave-search".into()],
            ..Default::default()
        };
        save_agent_mcp_config(dir.path(), &cfg).unwrap();

        let back = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(back.recommended, cfg.recommended);
        assert_eq!(back.dismissed, cfg.dismissed);
    }

    /// Adversarial: an old file with a *flat* array is still migrated, and the
    /// migration must not invent recommendations.
    #[test]
    fn legacy_flat_migration_leaves_recommendations_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        let flat = serde_json::to_string(&vec![mcp_def("context7")]).unwrap();
        std::fs::write(dir.path().join("config").join("agent_mcp.json"), flat).unwrap();

        let cfg = load_agent_mcp_config(dir.path()).unwrap().unwrap();
        assert_eq!(cfg.catalog.len(), 1);
        assert!(cfg.recommended.is_empty());
        assert!(cfg.dismissed.is_empty());
    }

    // ── find_matches (ADR-124 §4.4) ──────────────────────────────────

    /// catalog hit answers `installed: true, source: catalog, uninstallable:
    /// false`, and `active` follows `active_names` — "installed but not
    /// activated" is the state the row must make visible.
    #[test]
    fn find_matches_reports_catalog_hit_and_activation() {
        let cfg = AgentMcpConfig {
            catalog: vec![
                McpServerConfigDef {
                    display_name: Some("Docling Tools".into()),
                    ..mcp_def("docling")
                },
                mcp_def("playwright"),
            ],
            active_names: Some(vec!["docling".into()]),
            ..Default::default()
        };

        // Matches the display name, not just the identity key.
        let hit = find_matches(&cfg, "tools", None);
        assert_eq!(hit.matches.len(), 1);
        let row = &hit.matches[0];
        assert_eq!(row.name, "docling");
        assert_eq!(row.display_name.as_deref(), Some("Docling Tools"));
        assert!(row.installed);
        assert_eq!(row.source, McpMatchSource::Catalog);
        assert!(row.active);
        assert!(!row.uninstallable, "catalog entries can only be deactivated");
        assert!(!hit.truncated);
    }

    /// A name present in both lists is reported once, as the `local` entry
    /// (it is the one `merged()` uses), and it is the only uninstallable kind.
    #[test]
    fn find_matches_prefers_local_over_catalog_for_the_same_name() {
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("docling")],
            local: vec![mcp_def("docling")],
            ..Default::default()
        };
        let hit = find_matches(&cfg, "docling", None);
        assert_eq!(hit.matches.len(), 1);
        assert_eq!(hit.matches[0].source, McpMatchSource::Local);
        assert!(hit.matches[0].uninstallable);
        assert!(!hit.matches[0].active, "not in active_names");
    }

    /// 0 hits is an empty array, not an error and not a listing.
    #[test]
    fn find_matches_misses_cleanly() {
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("docling")],
            ..Default::default()
        };
        let hit = find_matches(&cfg, "nothing-like-this", None);
        assert!(hit.matches.is_empty());
        assert!(!hit.truncated);

        // An empty / blank query must never degrade into a full listing.
        assert!(find_matches(&cfg, "", None).matches.is_empty());
        assert!(find_matches(&cfg, "   ", None).matches.is_empty());
    }

    /// Upper bound + `truncated`, exactly like §4.4 requires.
    #[test]
    fn find_matches_caps_at_ten_and_flags_truncation() {
        let cfg = AgentMcpConfig {
            catalog: (0..12).map(|i| mcp_def(&format!("mcp-{i:02}"))).collect(),
            ..Default::default()
        };
        let hit = find_matches(&cfg, "mcp-", None);
        assert_eq!(hit.matches.len(), FIND_MATCH_LIMIT);
        assert!(hit.truncated);

        let under = find_matches(&cfg, "mcp-0", None);
        assert_eq!(under.matches.len(), 10);
        assert!(!under.truncated, "exactly the limit is not truncated");
    }

    /// `requires_secrets` carries **names only**: the value sitting in `env`
    /// must not leak into the `find` answer (ADR-124 D8).
    #[test]
    fn find_matches_never_serializes_secret_values() {
        let mut entry = mcp_def("brave-search");
        entry.required_secrets = vec!["BRAVE_API_KEY".into()];
        entry
            .env
            .insert("BRAVE_API_KEY".into(), "sk-do-not-leak".into());
        let cfg = AgentMcpConfig {
            catalog: vec![entry],
            ..Default::default()
        };

        let hit = find_matches(&cfg, "brave", None);
        assert_eq!(hit.matches[0].requires_secrets, ["BRAVE_API_KEY"]);
        let json = serde_json::to_string(&hit).unwrap();
        assert!(!json.contains("sk-do-not-leak"), "secret value leaked: {json}");
        assert!(json.contains("BRAVE_API_KEY"));
    }

    /// `kind: skill` is not answered from this file — the merged skill
    /// registry owns skills, and answering here would invent rows.
    #[test]
    fn find_matches_ignores_skill_queries() {
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("docling")],
            ..Default::default()
        };
        assert!(find_matches(&cfg, "docling", Some(FindKind::Skill)).matches.is_empty());
        assert_eq!(find_matches(&cfg, "docling", Some(FindKind::Mcp)).matches.len(), 1);
    }

    /// A package recommendation is a real candidate (`source: recommended`,
    /// not installed, not uninstallable) — and it must not shadow or duplicate
    /// an installed entry of the same name.
    #[test]
    fn find_matches_reports_recommendations_that_are_not_installed() {
        let manifest = decl_manifest(
            "[[mcp_servers]]\npreset = \"brave-search\"\nrequired_secrets = [\"BRAVE_API_KEY\"]\n\
             [[mcp_servers]]\npreset = \"context7\"",
        );
        let cfg = AgentMcpConfig {
            catalog: vec![mcp_def("context7")],
            recommended: manifest.mcp_servers.clone(),
            ..Default::default()
        };

        let hit = find_matches(&cfg, "brave", None);
        assert_eq!(hit.matches.len(), 1);
        assert_eq!(hit.matches[0].name, "brave-search");
        assert_eq!(hit.matches[0].source, McpMatchSource::Recommended);
        assert!(!hit.matches[0].installed);
        assert!(!hit.matches[0].uninstallable);
        assert_eq!(hit.matches[0].requires_secrets, ["BRAVE_API_KEY"]);

        // Already in the catalogue → the catalogue row answers, no duplicate.
        let installed = find_matches(&cfg, "context7", None);
        assert_eq!(installed.matches.len(), 1);
        assert_eq!(installed.matches[0].source, McpMatchSource::Catalog);
    }
}
