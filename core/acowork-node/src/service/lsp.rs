//! LSP registry capability (ADR-091 §5.5).
//!
//! Eight operations over the node-owned server registry: read the merged
//! view, read the shipped presets, read an install script, add/update/delete
//! a server, run an install, read the in-flight install phase.
//!
//! Permission checks — who may run an install script — live in the Gateway,
//! the only process with a caller identity (§5.7). The node sees one
//! credential and one policy.
//!
//! The DTOs keep the wire shape the Desktop LSP panel consumes: the
//! envelope is camelCase, while a registry entry keeps the snake_case field
//! names of the shared `acowork_core::lsp` types.

use acowork_core::lsp::{LspInstallState, LspRuntimeEntry, LspServerEntry, LspServersConfig};
use async_trait::async_trait;
use indexmap::IndexMap;
use serde::Serialize;
use thiserror::Error;

use crate::model::lsp_registry::RegistryError;

/// The merged registry plus the two things a persisted file cannot say:
/// in-flight installs and merge collisions.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryView {
    pub version: u32,
    pub servers: IndexMap<String, LspRuntimeEntry>,
    /// Preset/custom key collisions from the last merge (§5.3): the user's
    /// entry won, and the UI must say so instead of hiding it.
    pub conflicts: Vec<String>,
    /// Keys whose install script is running now (D10 — memory only).
    pub installing: Vec<String>,
}

/// A mutation that may require a relay restart (§5.6 item 2: the flag is
/// what the UI raises its confirmation dialog from).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationOutcome {
    pub ok: bool,
    pub will_restart: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<LspRuntimeEntry>,
}

/// The install script text, shown before it is run (D14).
#[derive(Debug, Serialize)]
pub struct ScriptView {
    pub name: String,
    pub filename: String,
    pub path: String,
    pub platform: String,
    pub script: String,
}

/// What one install run settled on.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallOutcome {
    pub name: String,
    pub success: bool,
    /// What the registry now persists for this key.
    pub install_state: LspInstallState,
    /// Always `false` today: install converges through a forced probe
    /// instead of a restart (§5.10). Kept in the contract so the UI does
    /// not have to special-case this route if that ever changes.
    pub will_restart: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// The in-flight install phase (D10).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallStatus {
    pub name: String,
    pub installing: bool,
    pub install_state: LspInstallState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed_command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_install_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_check_ms: Option<u64>,
}

/// Why an LSP operation was refused. `Registry` carries the registry's own
/// rules verbatim; the script variants are the install path's.
#[derive(Debug, Error)]
pub enum LspError {
    #[error(transparent)]
    Registry(#[from] RegistryError),

    /// The server has no install script configured. Maps to 404 on the
    /// script route and 400 on the install route — the adapter decides,
    /// because the two routes ask different questions.
    #[error("LSP server {0} has no install script")]
    NoInstallScript(String),

    /// The configured script stem is not a safe file name. Maps to 400.
    #[error("{0}")]
    InvalidScriptName(String),

    /// The script is not present on this node. Maps to 404.
    #[error("Install script '{0}' not found on this node")]
    ScriptNotFound(String),
}

#[async_trait]
pub trait LspService: Send + Sync {
    /// The merged registry. A stale probe state also starts a background
    /// convergence (§5.8 trigger c); the answer never waits for it.
    async fn list(&self) -> RegistryView;

    /// The read-only shipped registry (D1: preset metadata is never editable).
    async fn presets(&self) -> LspServersConfig;

    /// The install script text of one server (D14).
    async fn script(&self, name: &str) -> Result<ScriptView, LspError>;

    /// Add a custom server (D4).
    async fn add_custom(
        &self,
        name: &str,
        metadata: LspServerEntry,
    ) -> Result<MutationOutcome, LspError>;

    /// Update the instance block. For a preset only `candidate_args` is
    /// accepted (D6).
    async fn update(
        &self,
        name: &str,
        metadata: LspServerEntry,
    ) -> Result<MutationOutcome, LspError>;

    /// Drop the record. The binary stays on disk (§5.5).
    async fn delete(&self, name: &str) -> Result<MutationOutcome, LspError>;

    /// Run the install script (D15) and persist what it produced.
    async fn install(&self, name: &str) -> Result<InstallOutcome, LspError>;

    /// The in-flight phase of one key (D10).
    async fn install_status(&self, name: &str) -> Result<InstallStatus, LspError>;
}
