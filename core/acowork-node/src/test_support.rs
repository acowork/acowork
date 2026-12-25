//! Shared test fixtures for the node HTTP routers (`#[cfg(test)]` only).
//!
//! Router tests need a `NodeHttpState` whose identity carries (or lacks)
//! a node token; the process table, LSP registry, relay handle and shell
//! table are inert so a route test never depends on the build machine
//! having a shell or a relay.

use std::sync::Arc;

use tokio::sync::RwLock;

use crate::model::config::NodeConfig;
use crate::model::identity::{EnrollmentState, NodeIdentity};
use crate::state::{NodeState, SharedNodeState};
use crate::adapter::http::state::{LspRelayControl, NodeHttpState};

/// A node HTTP state whose only variable is the enrollment token.
pub(crate) fn http_state(node_token: Option<&str>) -> NodeHttpState {
    NodeHttpState {
        node: Arc::new(NodeState::new(16)),
        config: NodeConfig::default(),
        identity: Arc::new(RwLock::new(NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "node-1".to_string(),
            node_token: node_token.map(str::to_string),
            gateway_addr: None,
            enrollment: EnrollmentState::Enrolled,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
            gateway_id: None,
        })),
        lsp: crate::middleware::domain::lsp_registry::for_tests(std::path::Path::new("."), None),
        lsp_relay: LspRelayControl::detached("127.0.0.1", 1),
        shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
    }
}

pub(crate) fn test_state() -> SharedNodeState {
    Arc::new(crate::state::NodeState::new(16))
}

/// One installed instance, for tests that need the install table populated.
pub(crate) fn installed_agent(
    instance_id: &str,
    agent_id: &str,
) -> crate::model::agent::InstalledAgent {
    let manifest = acowork_core::AgentManifest::from_toml(&format!(
        r#"
        agent_id = "{agent_id}"
        version = "1.0.0"
        name = "Test Agent"
        description = "Test"
        author = "test"
        runtime_version = "0.1.0"
        [llm]
        provider = "openai"
        model = "gpt-4"
        "#
    ))
    .unwrap();
    crate::model::agent::InstalledAgent {
        instance_id: instance_id.to_string(),
        agent_id: agent_id.to_string(),
        version: "1.0.0".to_string(),
        name: "Test Agent".to_string(),
        install_path: format!("D:/tmp/{instance_id}"),
        manifest,
    }
}

pub(crate) fn test_config() -> NodeConfig {
    let tmp = tempfile::tempdir().unwrap();
    NodeConfig {
        home: tmp.path().to_path_buf(),
        ..NodeConfig::default()
    }
}

// ── refresh_live_advertise_host (§6.3.3) ─────────────────────────

/// ADR-073: any valid UUID works for lifecycle tests.
pub(crate) const TEST_INSTANCE_ID: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";
