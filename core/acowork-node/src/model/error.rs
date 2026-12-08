//! Error types for acowork-node (data model layer).
//!
//! No crate-internal imports: the MQTT client error type lives in
//! [`crate::model::mqtt_error`], not in the control plane.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum NodeError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Config error: {0}")]
    Config(String),

    #[error("Identity error: {0}")]
    Identity(String),

    #[error("MQTT error: {0}")]
    Mqtt(String),

    #[error("MQTT client error: {0}")]
    MqttClient(#[from] crate::model::mqtt_error::NodeMqttClientError),

    #[error("Protocol error: {0}")]
    Protocol(String),

    /// Command reached the node but the required capability is not
    /// implemented yet (e.g. `start` before Phase 2b). Surfaced to the
    /// Gateway as a `not_implemented` NodeEvent.
    #[error("Command not implemented: {0}")]
    NotImplemented(String),

    // ── Migrated from GatewayError (ADR-055 §6.20 re-base) ──────────
    // These variants mirror the GatewayError arms used by the code
    // migrated from `package_manager/` and `lifecycle/` so the
    // migration is a mechanical error-type swap, not a semantic change.

    /// Package install / uninstall / clone / publish failure.
    #[error("Package error: {0}")]
    Package(String),

    /// Referenced agent is not installed on this node.
    #[error("Agent not found: {0}")]
    AgentNotFound(String),

    /// Agent is already running (spawn / install would conflict).
    #[error("Agent already running: {0}")]
    AgentAlreadyRunning(String),

    /// Agent is not currently running.
    #[error("Agent not running: {0}")]
    AgentNotRunning(String),

    /// A start for this instance is already between its reservation and
    /// its commit. NOT an error for the caller's purposes: the instance
    /// is coming up, it just must not be started twice.
    #[error("Agent start already in flight: {0}")]
    AgentStartInFlight(String),

    /// A stop for this instance is in flight; starting now would race the
    /// kill and leave two processes claiming one instance identity.
    #[error("Agent stop already in flight: {0}")]
    AgentStopInFlight(String),

    /// The start was superseded before it could commit (a stop landed in
    /// between). The spawned process has been terminated.
    #[error("Agent start superseded before commit: {0}")]
    AgentStartSuperseded(String),

    /// Runtime process lifecycle failure (spawn/kill/health).
    #[error("Lifecycle error: {0}")]
    Lifecycle(String),

    /// Package signature / signing failure.
    #[error("Sign error: {0}")]
    Sign(String),

    /// One-shot memory migration failure (ADR-101 decision 10): the legacy
    /// workspace store could not be read, was too large to hand over, or the
    /// memory service refused it. Never retried silently — see
    /// [`crate::middleware::domain::memory_migration`].
    #[error("Memory migration error: {0}")]
    MemoryMigration(String),
}

pub type Result<T> = std::result::Result<T, NodeError>;

