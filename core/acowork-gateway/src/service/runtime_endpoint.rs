//! Runtime HTTP endpoint lookup (ADR-133 / G-002 / ADR-055 D3).
//!
//! HTTP readers that only need `get_endpoint` call this trait instead of
//! locking `AppState.runtime_http_registry`. Writers / MQTT / tests that
//! need the full registry use [`RuntimeEndpointService::shared`].

use std::sync::Arc;

use async_trait::async_trait;

use crate::adapter::http::proxy::SharedRuntimeHttpRegistry;

/// Build the production endpoint service around a shared registry.
pub fn new_runtime_endpoint_service(
    runtime_http_registry: SharedRuntimeHttpRegistry,
) -> Arc<dyn RuntimeEndpointService> {
    Arc::new(GatewayRuntimeEndpointService {
        runtime_http_registry,
    })
}

/// Lookup a Runtime's reverse-proxy HTTP base URL by agent/instance id.
#[async_trait]
pub trait RuntimeEndpointService: Send + Sync {
    /// Endpoint URL for `id`, if the Runtime has published one.
    async fn get_endpoint(&self, id: &str) -> Option<String>;

    /// Shared registry Arc (proxy writers, MQTT register, tests).
    fn shared(&self) -> SharedRuntimeHttpRegistry;
}

/// Production [`RuntimeEndpointService`] — thin wrapper over the registry.
struct GatewayRuntimeEndpointService {
    runtime_http_registry: SharedRuntimeHttpRegistry,
}

#[async_trait]
impl RuntimeEndpointService for GatewayRuntimeEndpointService {
    async fn get_endpoint(&self, id: &str) -> Option<String> {
        self.runtime_http_registry.read().await.get_endpoint(id)
    }

    fn shared(&self) -> SharedRuntimeHttpRegistry {
        self.runtime_http_registry.clone()
    }
}
