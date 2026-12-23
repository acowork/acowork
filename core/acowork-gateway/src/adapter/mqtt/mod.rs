//! MQTT module — embedded broker, client, and event bus (ADR-033).
//!
//! This module implements the MQTT-based event bus that replaces the
//! previous gRPC + WebSocket protocol stack. In Phase 1, the broker
//! runs alongside the existing gRPC server (dual-channel coexistence).
//!
//! ## Architecture
//!
//! - **Broker** (`broker.rs`): rumqttd embedded in-process, listening on
//!   `127.0.0.1:19875` (MQTT 3.1.1 / TCP).
//! - **Gateway Publisher** (`client.rs` + `global_resources_publisher.rs`):
//!   Gateway's own MQTT client (`client_id: gateway:publisher`) that
//!   publishes `acowork/global/{kind}` Retained topics.
//! - **ACL** (`acl.rs`): Access control configuration (permissive in Phase 1).
//! - **Agent Registry** (`agent_registry.rs`): Online status tracking via LWT.
//! - **Dispatch** (`dispatch/`): Plain-text MQTT message dispatcher
//!   (http_port registration + agent status update) with topic wildcard matcher.
//!
//! See `docs/zh/protocols/mqtt.md` for the full protocol specification.

pub mod bootstrap_publisher;
pub mod broker;
pub mod client;
pub mod connection_driver;
pub mod dispatch;
pub mod global_resources_builders;
pub mod global_resources_publisher;
pub mod inventory_notifier;
pub mod readiness;
pub mod sidecar;
pub mod tcp_filter;

// Control-plane modules live in domain; reach them only via service (ADR-133).
pub use crate::service::mqtt_control::{
    acl, agent_registry, enrollment, node_control, node_registry,
};

// Re-export key types
pub use acl::{AclConfig, AclConfigError, AclPermission, AclRule};
pub use bootstrap_publisher::{
    BootstrapPublisher, BootstrapPublisherHandle, BootstrapPublisherOptions, TOPIC_BOOTSTRAP,
};
pub use broker::{
    BrokerAuth, MqttBrokerError, MqttBrokerHandle, RemoteMqttAuth, RemoteMqttListener,
    start_broker, start_broker_with_auth,
};
pub use client::{GatewayMqttClient, GatewayMqttClientError, MqttMessageCallback, MqttQoS};
pub use connection_driver::{ConnectionDriver, Drive};
pub use enrollment::{
    EnrollmentTokenStore, NodeTokenStore, SharedEnrollmentTokenStore, SharedNodeTokenStore,
    TokenValidation, new_shared_enrollment_store, new_shared_node_token_store,
};
pub use global_resources_publisher::{
    MqttGlobalResourcesPublisher, MqttPublisherHandle, MqttPublisherTrigger,
};
pub use inventory_notifier::{
    InventoryNotifierHandle, InventoryNotifierTrigger, MqttInventoryNotifier, TOPIC_INVENTORY,
};
pub use node_registry::{
    NodeRegistry, SharedNodeRegistry, new_shared_registry as new_shared_node_registry,
};
