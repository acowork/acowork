//! [`NodeIdentityService`] for the running daemon (ADR-075 D4).
//!
//! Order matters and is the whole point of the implementation: validate →
//! persist → publish. A node that renames in memory but dies before the
//! write leaves a heartbeat that resurrects the old name, so the write
//! comes first and a failed write rolls the in-memory value back.

use std::path::PathBuf;
use std::sync::Arc;

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
use acowork_core::node::{node_info_topic, node_name_is_valid};
use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::middleware::common::mqtt_dispatcher::publish_envelope;
use crate::model::config::NodeConfig;
use crate::model::identity::NodeIdentity;
use crate::model::node_info::build_node_info;
use crate::service::node_identity::{NodeIdentityService, RenameError, RenameOutcome};
use crate::state::SharedNodeState;

/// The daemon's rename capability.
pub struct DaemonNodeIdentityService {
    identity: Arc<RwLock<NodeIdentity>>,
    config: NodeConfig,
    home: PathBuf,
    node: SharedNodeState,
}

impl DaemonNodeIdentityService {
    pub fn new(
        identity: Arc<RwLock<NodeIdentity>>,
        config: NodeConfig,
        home: PathBuf,
        node: SharedNodeState,
    ) -> Self {
        Self { identity, config, home, node }
    }
}

#[async_trait]
impl NodeIdentityService for DaemonNodeIdentityService {
    async fn rename(&self, new_name: &str) -> Result<RenameOutcome, RenameError> {
        let new_name = new_name.trim().to_string();
        if !node_name_is_valid(&new_name) {
            return Err(RenameError::InvalidName);
        }

        // Persist BEFORE publishing.
        let (node_id, identity, agent_count) = {
            let mut identity = self.identity.write().await;
            let old = identity.node_name.clone();
            if old == new_name {
                // Idempotent (ADR-075 D4): nothing to persist or publish.
                return Ok(RenameOutcome { node_name: new_name, changed: false });
            }
            identity.node_name = new_name.clone();
            if let Err(e) = identity.save(&self.home) {
                // Roll back so the next heartbeat cannot overwrite
                // identity.json with a name that was rejected.
                identity.node_name = old;
                tracing::warn!(error = %e, "Failed to persist node rename to identity.json");
                return Err(RenameError::PersistFailed(e.to_string()));
            }
            tracing::info!(
                node_id = %identity.node_id,
                node_name = %new_name,
                "Node display name renamed"
            );
            let snapshot = identity.clone();
            let count = self.node.agent_count() as u32;
            (snapshot.node_id.clone(), snapshot, count)
        };

        // Retained-info republish: a convergence shortcut, not the source
        // of truth — the daemon re-reads identity.json each heartbeat.
        let live_host = self
            .node.live_advertise_host
            .lock()
            .map(|h| h.clone())
            .unwrap_or_default();
        let info = build_node_info(&identity, &self.config, &live_host, agent_count);
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeInfo(info)),
        };
        if let Err(e) = publish_envelope(node_info_topic(&node_id), envelope, true).await {
            tracing::warn!(
                node_id = %node_id,
                error = %e,
                "Failed to republish node info after rename"
            );
        }

        Ok(RenameOutcome { node_name: new_name, changed: true })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::identity::EnrollmentState;
    use crate::state::NodeState;

    fn service(home: &std::path::Path) -> (DaemonNodeIdentityService, Arc<RwLock<NodeIdentity>>) {
        let identity = Arc::new(RwLock::new(NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "node-1".to_string(),
            node_token: Some("test-token".to_string()),
            gateway_addr: Some("127.0.0.1:19875".to_string()),
            enrollment: EnrollmentState::Enrolled,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
            gateway_id: None,
        }));
        let config = NodeConfig { home: home.to_path_buf(), ..NodeConfig::default() };
        let node = Arc::new(NodeState::new(8));
        (
            DaemonNodeIdentityService::new(
                identity.clone(),
                config,
                home.to_path_buf(),
                node,
            ),
            identity,
        )
    }

    /// The rename must land in BOTH identity.json (durable) and the live
    /// identity the daemon publishes from — and never touch node_id.
    #[tokio::test]
    async fn rename_persists_and_updates_the_live_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, identity) = service(tmp.path());

        let outcome = svc.rename("gpu-2").await.unwrap();
        assert_eq!(outcome, RenameOutcome { node_name: "gpu-2".into(), changed: true });
        assert_eq!(identity.read().await.node_name, "gpu-2");

        let disk = NodeIdentity::load_for(tmp.path(), "127.0.0.1:19875")
            .unwrap()
            .unwrap();
        assert_eq!(disk.node_name, "gpu-2");
        assert_eq!(disk.node_id, identity.read().await.node_id);
    }

    #[tokio::test]
    async fn renaming_to_the_current_name_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, _) = service(tmp.path());
        let outcome = svc.rename("node-1").await.unwrap();
        assert!(!outcome.changed);
        assert!(!NodeIdentity::path(tmp.path()).exists());
    }

    #[tokio::test]
    async fn an_invalid_slug_never_reaches_identity_json() {
        for bad in ["", "A", "has space", "double--hyphen", "trailing-", "local"] {
            let tmp = tempfile::tempdir().unwrap();
            let (svc, identity) = service(tmp.path());
            assert_eq!(svc.rename(bad).await.unwrap_err(), RenameError::InvalidName);
            assert_eq!(identity.read().await.node_name, "node-1");
            assert!(!NodeIdentity::path(tmp.path()).exists());
        }
    }

    /// A name that only differs by surrounding whitespace is the same
    /// slug after trimming — the service trims before validating.
    #[tokio::test]
    async fn the_name_is_trimmed_before_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let (svc, _) = service(tmp.path());
        assert_eq!(svc.rename("  gpu-2  ").await.unwrap().node_name, "gpu-2");
    }
}
