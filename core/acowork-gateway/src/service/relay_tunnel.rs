//! Relay tunnel enable / disable / status (ADR-133 / G-002).
//!
//! HTTP adapters call this trait instead of `AppState.relay_client`.
//! Config persistence stays in the HTTP handler (design doc 24 §6.3).

use std::sync::Arc;

use async_trait::async_trait;

use crate::adapter::relay::client::{RelayClient, RelayClientStatus};

/// Build the production relay-tunnel service around a shared client.
pub fn new_relay_tunnel_service(relay_client: Arc<RelayClient>) -> Arc<dyn RelayTunnelService> {
    Arc::new(GatewayRelayTunnelService { relay_client })
}

/// Runtime enable / disable / status for the outbound relay WSS tunnel.
#[async_trait]
pub trait RelayTunnelService: Send + Sync {
    /// Current tunnel status snapshot.
    fn status(&self) -> RelayClientStatus;

    /// Start (or retarget) the tunnel supervisor toward `url`.
    async fn enable(&self, url: String) -> Result<(), String>;

    /// Stop the tunnel supervisor.
    async fn disable(&self);
}

/// Production [`RelayTunnelService`] — thin wrapper over [`RelayClient`].
struct GatewayRelayTunnelService {
    relay_client: Arc<RelayClient>,
}

#[async_trait]
impl RelayTunnelService for GatewayRelayTunnelService {
    fn status(&self) -> RelayClientStatus {
        self.relay_client.status()
    }

    async fn enable(&self, url: String) -> Result<(), String> {
        self.relay_client.enable(url).await
    }

    async fn disable(&self) {
        self.relay_client.disable().await;
    }
}
