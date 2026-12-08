//! MQTT client error data model.
//!
//! The error *type* is data; the client that produces it is middleware
//! (`control/mqtt.rs` today, `middleware/common/mqtt_client.rs` in S3).
//! Keeping the type here is what lets `model/error.rs` carry the
//! `MqttClient` variant without importing the control plane.

use acowork_mqtt_session::MqttClientError;

/// Error type for the node MQTT client.
#[derive(Debug, thiserror::Error)]
pub enum NodeMqttClientError {
    #[error("MQTT connection error: {0}")]
    Connection(String),
    #[error("MQTT publish error: {0}")]
    Publish(String),
    #[error("MQTT subscribe error: {0}")]
    Subscribe(String),
}

impl From<MqttClientError> for NodeMqttClientError {
    fn from(e: MqttClientError) -> Self {
        match e {
            MqttClientError::Connection(s) => NodeMqttClientError::Connection(s),
            MqttClientError::Publish(s) => NodeMqttClientError::Publish(s),
            MqttClientError::Subscribe(s) => NodeMqttClientError::Subscribe(s),
        }
    }
}
