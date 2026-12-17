//! Intent wake-then-deliver service (ADR-133 / G-001).
//!
//! HTTP adapters deliver Intents through this trait instead of building a
//! [`DeliveryContext`] and calling the free function directly. The domain
//! keeps [`wake_and_deliver`] for cron / sweeper; the trait wraps it with a
//! late-bound control-plane slot (registry + node_control + mqtt).

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::RwLock;

pub use crate::middleware::domain::intent::delivery::{
    ChatGrant, DeliveryContext, DeliveryError, DeliveryRequest, IntentDeliveryPlane,
};

use crate::startup::state::GatewayState;

/// Build the production intent-delivery service (plane attached later at boot).
pub fn new_gateway_intent_delivery(
    state: Arc<RwLock<GatewayState>>,
) -> Arc<dyn IntentDeliveryService> {
    Arc::new(
        crate::middleware::domain::intent::delivery::GatewayIntentDelivery::new(state),
    )
}

/// Wake-then-deliver used by HTTP adapters.
#[async_trait]
pub trait IntentDeliveryService: Send + Sync {
    /// Late-bind the MQTT / registry / node-control plane constructed at boot.
    fn attach_plane(&self, plane: IntentDeliveryPlane);

    /// Deliver one Intent, waking the target Runtime when offline.
    async fn wake_and_deliver(
        &self,
        req: &DeliveryRequest,
        wake_deadline: std::time::Duration,
    ) -> Result<(), DeliveryError>;
}
