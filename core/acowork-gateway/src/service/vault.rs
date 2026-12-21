//! Vault lock/unlock service (ADR-133).
//!
//! Adapters call this trait instead of reaching into `GatewayState.vault` or
//! the domain helper directly. The façade re-exports keep existing type paths
//! (`VaultFacade`, key listing, …) compiling for domain and tests.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

pub use crate::middleware::domain::vault::*;

use crate::startup::state::GatewayState;

/// Build the production vault service bound to shared gateway state.
pub fn new_gateway_vault_service(state: Arc<RwLock<GatewayState>>) -> Arc<dyn VaultService> {
    Arc::new(crate::middleware::domain::vault::GatewayVaultService::new(
        state,
    ))
}

/// Lock / unlock / readiness restore for the Gateway vault.
#[async_trait]
pub trait VaultService: Send + Sync {
    /// Whether the in-memory master key is currently held.
    async fn is_unlocked(&self) -> bool;

    /// Zeroize the master key and demote the vault readiness handle.
    async fn lock(&self) -> Result<(), String>;

    /// Unlock with a password (slow KDF on the blocking pool), mark the vault
    /// subsystem Ready, and optionally republish global resources.
    async fn unlock(
        &self,
        password: String,
        detail: String,
        republish: Option<crate::adapter::mqtt::MqttPublisherTrigger>,
    ) -> Result<(), String>;

    /// Resolve an API key for `provider` (transport-agnostic key-release surface).
    async fn get_key(&self, provider: &str) -> Result<String, String>;
}
