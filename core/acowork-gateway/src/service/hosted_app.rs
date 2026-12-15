//! Hosted-app framework service (ADR-133 / G-006).
//!
//! Covers the install / start / stop / status surface used by
//! `adapter/app`. Ticket minting and axum routes stay on the adapter.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::RwLock;

pub use crate::middleware::domain::hosted_app::*;

use crate::startup::state::GatewayState;

/// Build the production hosted-app service bound to shared gateway state.
pub fn new_gateway_app_framework(
    state: Arc<RwLock<GatewayState>>,
) -> Arc<dyn AppFrameworkService> {
    Arc::new(crate::middleware::domain::hosted_app::GatewayAppFrameworkService::new(state))
}

/// Install / lifecycle / status for hosted apps (ADR-116).
#[async_trait]
pub trait AppFrameworkService: Send + Sync {
    /// Process status string for one registered app.
    async fn status(&self, manifest: &acowork_core::app::AppManifest) -> &'static str;

    /// Resolved listen port, if the process has advertised one.
    async fn resolve_port(&self, manifest: &acowork_core::app::AppManifest) -> Option<u16>;

    /// MCP base URL when the app is up.
    async fn mcp_url(&self, manifest: &acowork_core::app::AppManifest) -> Option<String>;

    /// Stop a running generic app; returns the PID that was signalled.
    async fn stop_app(&self, app_id: &str) -> Option<u32>;

    /// Wait until `pid` is gone (best-effort).
    async fn wait_process_gone(&self, pid: u32, timeout: Duration);

    /// Stop then start after install / rollback.
    async fn restart_app(
        &self,
        apps_root: &Path,
        manifest: &acowork_core::app::AppManifest,
        gateway_url: String,
        gateway_health_url: String,
        internal_service_token: Option<String>,
        publisher_token: Option<String>,
    ) -> Result<(), String>;

    /// Unpack + verify a `.app` package into `apps_root`.
    fn install_package(
        &self,
        apps_root: &Path,
        staging: &Path,
        opts: &install::InstallOptions,
    ) -> Result<install::InstallOutcome, install::InstallError>;

    /// Stream an upload into a staging file under `apps_root`.
    fn write_upload_with_limit(
        &self,
        apps_root: &Path,
        body: &[u8],
    ) -> Result<std::path::PathBuf, install::InstallError>;

    /// Current + historical versions for one app id.
    fn list_versions(
        &self,
        apps_root: &Path,
        app_id: &str,
    ) -> Result<(String, Vec<install::VersionInfo>), install::InstallError>;

    /// Point `current` at an older version directory.
    fn rollback_app(
        &self,
        apps_root: &Path,
        app_id: &str,
        version: &str,
    ) -> Result<acowork_core::app::AppInstallState, install::InstallError>;

    /// Remove one installed app (optionally purge private data).
    fn uninstall_app(
        &self,
        apps_root: &Path,
        app_id: &str,
        purge_data: bool,
    ) -> Result<(), install::InstallError>;
}
