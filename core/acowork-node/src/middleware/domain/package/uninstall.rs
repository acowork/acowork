//! Package uninstallation (migrated from gateway
//! `package_manager/uninstall.rs`, ADR-055 §6.20).
//!
//! The Gateway-side cron cleanup (S3.3) is intentionally NOT carried
//! over — cron scheduling is a Gateway global-resource concern; the
//! Gateway removes cron entries when it processes the uninstall result.

use std::path::Path;

use crate::model::error::{NodeError, Result};
use crate::state::NodeState;

/// Uninstall a .bot package
///
/// ADR-073: the target is located by instance identity (`instance_id`,
/// falling back to the package id for legacy commands).
pub fn uninstall_package(
    instance_id: &str,
    agent_id: &str,
    _install_dir: &Path,
    state: &NodeState,
) -> Result<()> {
    // ADR-073: the install table is keyed by instance identity.
    let key = instance_id.to_string();

    // Check if agent is installed
    let info = state
        .installed_get(&key)
        .ok_or_else(|| NodeError::AgentNotFound(key.clone()))?
        .clone();

    // Check if agent is running
    if state.is_running(&key) {
        return Err(NodeError::AgentAlreadyRunning(key.clone()));
    }

    // Remove install directory
    let agent_dir = Path::new(&info.install_path);
    if agent_dir.exists() {
        std::fs::remove_dir_all(agent_dir)
            .map_err(|e| NodeError::Package(format!("Failed to remove install dir: {}", e)))?;
    }

    // Remove from state
    state.remove_installed(&key);

    tracing::info!("Uninstalled agent instance: {} ({})", key, agent_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_uninstall_not_installed() {
        let state = NodeState::new(16);
        let install_dir = Path::new("/tmp/nonexistent");
        let result = uninstall_package("", "com.test.unknown", install_dir, &state);
        assert!(result.is_err());
    }

    fn seed(state: &NodeState, instance_id: &str, install_path: &Path) {
        state.add_installed(crate::test_support::installed_agent(
            instance_id,
            "com.test.a",
        ));
        state.installed_update(instance_id, |info| {
            info.install_path = install_path.to_string_lossy().to_string();
        });
    }

    #[test]
    fn uninstall_removes_the_directory_and_the_install_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let install_path = tmp.path().join("instance-1");
        std::fs::create_dir_all(install_path.join("workspace")).unwrap();
        std::fs::write(install_path.join("manifest.toml"), b"x").unwrap();

        let state = NodeState::new(16);
        seed(&state, "instance-1", &install_path);

        uninstall_package("instance-1", "com.test.a", tmp.path(), &state)
            .expect("uninstall of a stopped, installed instance");
        assert!(!install_path.exists(), "the install directory is gone");
        assert!(!state.is_installed("instance-1"));
    }

    /// A running instance is refused, and the refusal must be complete:
    /// no half-removed directory left behind for a later uninstall to
    /// trip over, and the install entry still there so the CLI can list
    /// (and stop) it.
    #[test]
    fn uninstall_refuses_a_running_instance_without_touching_anything() {
        let tmp = tempfile::tempdir().unwrap();
        let install_path = tmp.path().join("instance-2");
        std::fs::create_dir_all(&install_path).unwrap();

        let state = NodeState::new(16);
        seed(&state, "instance-2", &install_path);
        assert!(state.track_running(crate::model::agent::AgentSlot {
            instance_id: "instance-2".to_string(),
            agent_id: "com.test.a".to_string(),
            pid: 4242,
            started_at: chrono::Utc::now(),
            workspace: install_path.to_string_lossy().to_string(),
            dev_mode: false,
            debug_port: None,
            http_port: 19950,
        }));

        let err = uninstall_package("instance-2", "com.test.a", tmp.path(), &state)
            .expect_err("a running instance must not uninstall");
        assert!(matches!(err, NodeError::AgentAlreadyRunning(_)), "{err:?}");
        assert!(install_path.exists(), "nothing removed");
        assert!(state.is_installed("instance-2"), "entry kept for the stop");
    }
}
