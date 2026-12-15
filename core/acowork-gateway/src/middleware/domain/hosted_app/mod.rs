//! Hosted-application domain (ADR-116 / ADR-133 G-006).
//!
//! Registry, supervisor and install jobs — no axum. HTTP edges stay in
//! `adapter/app`.

pub mod install;
pub mod install_jobs;
pub mod registry;
pub mod supervisor;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::RwLock;

use crate::startup::state::GatewayState;

/// Production [`crate::service::AppFrameworkService`].
pub struct GatewayAppFrameworkService {
    state: Arc<RwLock<GatewayState>>,
}

impl GatewayAppFrameworkService {
    pub fn new(state: Arc<RwLock<GatewayState>>) -> Self {
        Self { state }
    }
}

#[async_trait::async_trait]
impl crate::service::AppFrameworkService for GatewayAppFrameworkService {
    async fn status(&self, manifest: &acowork_core::app::AppManifest) -> &'static str {
        let gw = self.state.read().await;
        registry::app_status(&gw, manifest)
    }

    async fn resolve_port(&self, manifest: &acowork_core::app::AppManifest) -> Option<u16> {
        let gw = self.state.read().await;
        registry::resolve_app_port(&gw, manifest)
    }

    async fn mcp_url(&self, manifest: &acowork_core::app::AppManifest) -> Option<String> {
        let gw = self.state.read().await;
        registry::app_mcp_url(&gw, manifest)
    }

    async fn stop_app(&self, app_id: &str) -> Option<u32> {
        supervisor::stop_app(app_id, &self.state).await
    }

    async fn wait_process_gone(&self, pid: u32, timeout: Duration) {
        supervisor::wait_process_gone(pid, timeout).await
    }

    async fn restart_app(
        &self,
        apps_root: &Path,
        manifest: &acowork_core::app::AppManifest,
        gateway_url: String,
        gateway_health_url: String,
        internal_service_token: Option<String>,
        publisher_token: Option<String>,
    ) -> Result<(), String> {
        supervisor::restart_app(
            apps_root,
            manifest,
            self.state.clone(),
            gateway_url,
            gateway_health_url,
            internal_service_token,
            publisher_token,
        )
        .await
    }

    fn install_package(
        &self,
        apps_root: &Path,
        staging: &Path,
        opts: &install::InstallOptions,
    ) -> Result<install::InstallOutcome, install::InstallError> {
        install::install_app_package(apps_root, staging, opts)
    }

    fn write_upload_with_limit(
        &self,
        apps_root: &Path,
        body: &[u8],
    ) -> Result<std::path::PathBuf, install::InstallError> {
        install::write_upload_with_limit(apps_root, body)
    }

    fn list_versions(
        &self,
        apps_root: &Path,
        app_id: &str,
    ) -> Result<(String, Vec<install::VersionInfo>), install::InstallError> {
        install::list_versions(apps_root, app_id)
    }

    fn rollback_app(
        &self,
        apps_root: &Path,
        app_id: &str,
        version: &str,
    ) -> Result<acowork_core::app::AppInstallState, install::InstallError> {
        install::rollback_app(apps_root, app_id, version)
    }

    fn uninstall_app(
        &self,
        apps_root: &Path,
        app_id: &str,
        purge_data: bool,
    ) -> Result<(), install::InstallError> {
        install::uninstall_app(apps_root, app_id, purge_data)
    }
}
