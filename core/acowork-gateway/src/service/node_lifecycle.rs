//! Node agent lifecycle commands (ADR-133 / G-002).
//!
//! HTTP adapters call this trait instead of `AppState.node_control` for the
//! install / start / stop / uninstall / clone / upgrade / publish / skills
//! command surface. MQTT dispatch, IntentDeliveryPlane, and autostart still
//! hold a [`NodeControlClient`] directly; [`NodeLifecycleService::as_client`]
//! exposes the same handle when a plane attach needs it.

use std::sync::Arc;

use acowork_core::mqtt_proto::NodeEvent;
use async_trait::async_trait;

pub use crate::middleware::domain::mqtt_control::node_control::{
    NodeControlClient, NodeControlError, NodeInstallDispatch, NodePackageSource,
};

/// Build the production lifecycle service around a shared control client.
pub fn new_node_lifecycle_service(client: NodeControlClient) -> Arc<dyn NodeLifecycleService> {
    Arc::new(GatewayNodeLifecycleService { client })
}

/// Gateway → Node agent lifecycle command surface used by HTTP.
#[async_trait]
pub trait NodeLifecycleService: Send + Sync {
    /// Underlying control client (IntentDeliveryPlane / late attach).
    fn as_client(&self) -> NodeControlClient;

    /// Install from a node-local spooled path (awaits the NodeEvent reply).
    async fn install_agent(
        &self,
        dispatch: NodeInstallDispatch<'_>,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Fire-and-forget install from a Gateway-hosted download URL.
    async fn install_agent_by_url(
        &self,
        dispatch: NodeInstallDispatch<'_>,
    ) -> Result<(), NodeControlError>;

    /// Start an agent Runtime on a node.
    async fn start_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        dev_mode: bool,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Stop an agent Runtime on a node.
    async fn stop_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Uninstall an agent package on a node.
    async fn uninstall_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Clone an installed agent on its hosting node.
    #[allow(clippy::too_many_arguments)]
    async fn clone_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        new_agent_id: &str,
        mode: &str,
        new_name: &str,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Fire-and-forget upgrade from a Gateway-hosted download URL.
    /// `operation_id` rides as the command's `request_id` (ADR-059 §6).
    async fn upgrade_agent_by_url(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        package_url: &str,
        dev_mode: bool,
        operation_id: &str,
    ) -> Result<(), NodeControlError>;

    /// Publish-preparation checks on a node.
    async fn publish_prepare(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        clean: bool,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Build (and optionally sign) a .bot package on a node.
    async fn publish_build(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        output_dir: &str,
        sign: bool,
        key_dir: &str,
    ) -> Result<NodeEvent, NodeControlError>;

    /// Import a skills ZIP on a node (path is node-local).
    async fn skills_import(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        zip_path: &str,
    ) -> Result<NodeEvent, NodeControlError>;
}

/// Install-style reply check (`ok` | `in_progress`).
pub fn check_install_reply(agent_id: &str, event: &NodeEvent) -> Result<(), NodeControlError> {
    NodeControlClient::check_install_reply(agent_id, event)
}

/// Lifecycle reply check (idempotent successes included).
pub fn check_reply(agent_id: &str, event: &NodeEvent) -> Result<(), NodeControlError> {
    NodeControlClient::check_reply(agent_id, event)
}

/// Production [`NodeLifecycleService`] — thin wrapper over [`NodeControlClient`].
struct GatewayNodeLifecycleService {
    client: NodeControlClient,
}

#[async_trait]
impl NodeLifecycleService for GatewayNodeLifecycleService {
    fn as_client(&self) -> NodeControlClient {
        self.client.clone()
    }

    async fn install_agent(
        &self,
        dispatch: NodeInstallDispatch<'_>,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client.install_agent(dispatch).await
    }

    async fn install_agent_by_url(
        &self,
        dispatch: NodeInstallDispatch<'_>,
    ) -> Result<(), NodeControlError> {
        self.client.install_agent_by_url(dispatch).await
    }

    async fn start_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        dev_mode: bool,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .start_agent(node_id, instance_id, agent_id, dev_mode)
            .await
    }

    async fn stop_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        reason: &str,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .stop_agent(node_id, instance_id, agent_id, reason)
            .await
    }

    async fn uninstall_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .uninstall_agent(node_id, instance_id, agent_id)
            .await
    }

    async fn clone_agent(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        new_agent_id: &str,
        mode: &str,
        new_name: &str,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .clone_agent(node_id, instance_id, agent_id, new_agent_id, mode, new_name)
            .await
    }

    async fn upgrade_agent_by_url(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        package_url: &str,
        dev_mode: bool,
        operation_id: &str,
    ) -> Result<(), NodeControlError> {
        self.client
            .upgrade_agent_by_url(
                node_id,
                instance_id,
                agent_id,
                package_url,
                dev_mode,
                operation_id,
            )
            .await
    }

    async fn publish_prepare(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        clean: bool,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .publish_prepare(node_id, instance_id, agent_id, clean)
            .await
    }

    async fn publish_build(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        output_dir: &str,
        sign: bool,
        key_dir: &str,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .publish_build(node_id, instance_id, agent_id, output_dir, sign, key_dir)
            .await
    }

    async fn skills_import(
        &self,
        node_id: &str,
        instance_id: &str,
        agent_id: &str,
        zip_path: &str,
    ) -> Result<NodeEvent, NodeControlError> {
        self.client
            .skills_import(node_id, instance_id, agent_id, zip_path)
            .await
    }
}
