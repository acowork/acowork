//! Platform-facing turn events after Projection (design 40 §3.6 / ARP-min).

use serde::{Deserialize, Serialize};

/// Events the SessionSupervisor emits toward ARP-min / tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PlatformEvent {
    TextDelta { text: String },
    ReasoningDelta { text: String },
    ToolCallBegin {
        call_id: String,
        name: String,
        #[serde(default)]
        input_json: String,
    },
    ToolCallEnd {
        call_id: String,
        #[serde(default)]
        output_json: String,
    },
    Usage {
        #[serde(default)]
        input_tokens: Option<u64>,
        #[serde(default)]
        output_tokens: Option<u64>,
    },
    PermissionRequest {
        request_id: String,
        #[serde(default)]
        detail: String,
    },
    TurnEnd,
    TurnError { message: String },
}

/// Raw vendor-side events before Projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VendorEvent {
    /// Generic named chunk; Projection maps `name` via profile tables.
    Named {
        name: String,
        #[serde(default)]
        payload: serde_json::Value,
    },
    TextDelta { text: String },
    ReasoningDelta { text: String },
    ToolCallBegin {
        call_id: String,
        name: String,
        #[serde(default)]
        input_json: String,
    },
    ToolCallEnd {
        call_id: String,
        #[serde(default)]
        output_json: String,
    },
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    PermissionRequest {
        request_id: String,
        detail: String,
    },
    TurnEnd,
    TurnError { message: String },
}
