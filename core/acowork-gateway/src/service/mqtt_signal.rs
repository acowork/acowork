//! MQTT signal service (ADR-133 / G-002 / ADR-033).
//!
//! Owns the two fire-and-forget wake handles HTTP uses after mutating
//! global resources or the installed-agents inventory:
//! [`MqttPublisherTrigger`] (republish `acowork/global/*`) and
//! [`InventoryNotifierTrigger`] (`acowork/desktop/inventory`).
//!
//! Boot dual-wires the same triggers into `AppState.mqtt_publisher_trigger`
//! / `inventory_trigger` for Probe attach, MQTT dispatch, and
//! [`VaultService::unlock`]'s `Option<MqttPublisherTrigger>` parameter —
//! prefer [`MqttSignalService::publisher_trigger`] when unlocking via HTTP.

use std::sync::Arc;

use crate::adapter::mqtt::{InventoryNotifierTrigger, MqttPublisherTrigger};

/// Build the production signal service around the shared triggers.
pub fn new_mqtt_signal_service(
    publisher: Option<MqttPublisherTrigger>,
    inventory: Option<InventoryNotifierTrigger>,
) -> Arc<dyn MqttSignalService> {
    Arc::new(GatewayMqttSignal {
        publisher,
        inventory,
    })
}

/// Resource / inventory republish signals used by HTTP adapters.
pub trait MqttSignalService: Send + Sync {
    /// Wake the global-resources publisher (no-op when unset).
    fn republish_resources(&self);

    /// Wake the desktop inventory notifier (no-op when unset).
    fn notify_inventory(&self);

    /// Whether either signal handle is wired (MQTT path live).
    fn is_available(&self) -> bool;

    /// Clone of the publisher trigger for vault unlock / Probe attach.
    fn publisher_trigger(&self) -> Option<MqttPublisherTrigger>;

    /// Clone of the inventory trigger (dispatch / tests).
    fn inventory_trigger(&self) -> Option<InventoryNotifierTrigger>;
}

struct GatewayMqttSignal {
    publisher: Option<MqttPublisherTrigger>,
    inventory: Option<InventoryNotifierTrigger>,
}

impl MqttSignalService for GatewayMqttSignal {
    fn republish_resources(&self) {
        if let Some(t) = self.publisher.as_ref() {
            t.trigger();
        }
    }

    fn notify_inventory(&self) {
        if let Some(t) = self.inventory.as_ref() {
            t.notify();
        }
    }

    fn is_available(&self) -> bool {
        self.publisher.is_some() || self.inventory.is_some()
    }

    fn publisher_trigger(&self) -> Option<MqttPublisherTrigger> {
        self.publisher.clone()
    }

    fn inventory_trigger(&self) -> Option<InventoryNotifierTrigger> {
        self.inventory.clone()
    }
}
