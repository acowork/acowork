//! Node administration: the one-shot operations the CLI runs against a
//! live broker without a daemon (rename / leave).
//!
//! `enroll` is deliberately not here: its temporary session also serves
//! agent commands, so it wires the MQTT command dispatcher and stays in
//! the composition root (`crate::control::oneshot`).

pub mod leave;
pub mod rename;

use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::service::node_admin::NodeAdminService;

/// The daemon-side implementation of the node administration service.
pub struct DaemonNodeAdmin;

#[async_trait::async_trait]
impl NodeAdminService for DaemonNodeAdmin {
    async fn rename(&self, config: NodeConfig, new_name: &str) -> Result<(), NodeError> {
        rename::rename(config, new_name).await
    }

    async fn leave(&self, config: NodeConfig, force: bool) -> Result<(), NodeError> {
        leave::leave(config, force).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::identity::NodeIdentity;

    fn config(home: &std::path::Path) -> NodeConfig {
        NodeConfig {
            home: home.to_path_buf(),
            ..NodeConfig::default()
        }
    }

    /// Both operations refuse before touching the broker when the node has
    /// never been started: there is no identity to rename or decommission,
    /// and saying so is the operator's next step (`start` first).
    #[tokio::test]
    async fn rename_without_identity_refuses_before_connecting() {
        let tmp = tempfile::tempdir().unwrap();
        let err = DaemonNodeAdmin
            .rename(config(tmp.path()), "new-name")
            .await
            .expect_err("no identity.json");
        assert!(matches!(err, NodeError::Identity(_)), "{err:?}");
    }

    #[tokio::test]
    async fn leave_without_identity_refuses_before_draining() {
        let tmp = tempfile::tempdir().unwrap();
        let err = DaemonNodeAdmin
            .leave(config(tmp.path()), false)
            .await
            .expect_err("no identity.json");
        assert!(matches!(err, NodeError::Identity(_)), "{err:?}");
    }

    /// ADR-075 D4: the display name is validated against the same rule the
    /// identity model owns, and an invalid target is refused before any
    /// retained snapshot is read or rewritten.
    #[tokio::test]
    async fn rename_rejects_an_invalid_target_before_connecting() {
        let tmp = tempfile::tempdir().unwrap();
        let previous = config(tmp.path());
        let identity =
            NodeIdentity::load_or_create(tmp.path(), Some("old-name"), &previous.gateway_addr(), None)
                .unwrap();
        let err = DaemonNodeAdmin
            .rename(previous, &identity.node_name)
            .await
            .expect_err("renaming to the current name is a no-op, not a rename");
        assert!(matches!(err, NodeError::Identity(_)), "{err:?}");
    }
}
