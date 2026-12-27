//! Vendor event → platform event projection (design 40).

use crate::event::{PlatformEvent, VendorEvent};
use crate::profile::projection_cfg::ProjectionConfig;
use std::collections::HashMap;

/// Default ACP-ish name → platform event kind used when Profile has no override.
fn default_named_map() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("agent_message_chunk", "text_delta"),
        ("agent_thought_chunk", "reasoning_delta"),
        ("tool_call", "tool_call_begin"),
        ("tool_call_update", "tool_call_end"),
        ("usage_update", "usage"),
        ("token_usage", "usage"),
        ("permission_request", "permission_request"),
        ("session_notice", "session_notice"),
        ("compaction", "session_notice"),
        ("compact", "session_notice"),
        ("context_compaction", "session_notice"),
        ("truncated", "session_notice"),
        ("context_truncated", "session_notice"),
    ])
}

pub struct Projector {
    named: HashMap<String, String>,
}

impl Projector {
    pub fn new(cfg: &ProjectionConfig) -> Self {
        let mut named: HashMap<String, String> = default_named_map()
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        for m in &cfg.maps.event {
            named.insert(m.from.clone(), m.to.clone());
        }
        Self { named }
    }

    pub fn project(&self, event: VendorEvent) -> Option<PlatformEvent> {
        match event {
            VendorEvent::TextDelta { text } => Some(PlatformEvent::TextDelta { text }),
            VendorEvent::ReasoningDelta { text } => Some(PlatformEvent::ReasoningDelta { text }),
            VendorEvent::ToolCallBegin {
                call_id,
                name,
                input_json,
            } => Some(PlatformEvent::ToolCallBegin {
                call_id,
                name,
                input_json,
            }),
            VendorEvent::ToolCallEnd {
                call_id,
                output_json,
            } => Some(PlatformEvent::ToolCallEnd {
                call_id,
                output_json,
            }),
            VendorEvent::Usage {
                input_tokens,
                output_tokens,
                context_used,
                context_size,
                cache_read_tokens,
                cache_write_tokens,
            } => Some(PlatformEvent::Usage {
                input_tokens,
                output_tokens,
                context_used,
                context_size,
                cache_read_tokens,
                cache_write_tokens,
            }),
            VendorEvent::PermissionRequest { request_id, detail } => {
                Some(PlatformEvent::PermissionRequest { request_id, detail })
            }
            VendorEvent::SessionNotice { code, message } => {
                Some(PlatformEvent::SessionNotice { code, message })
            }
            VendorEvent::TurnEnd => Some(PlatformEvent::TurnEnd),
            VendorEvent::TurnError { message } => Some(PlatformEvent::TurnError { message }),
            VendorEvent::Named { name, payload } => self.project_named(&name, payload),
        }
    }

    fn project_named(&self, name: &str, payload: serde_json::Value) -> Option<PlatformEvent> {
        let to = self.named.get(name)?;
        match to.as_str() {
            "text_delta" => {
                let text = payload_str(&payload, &["text", "content", "delta"]).unwrap_or_default();
                Some(PlatformEvent::TextDelta { text })
            }
            "reasoning_delta" => {
                let text = payload_str(&payload, &["text", "content", "delta"]).unwrap_or_default();
                Some(PlatformEvent::ReasoningDelta { text })
            }
            "tool_call_begin" => Some(PlatformEvent::ToolCallBegin {
                call_id: payload_str(&payload, &["call_id", "toolCallId", "id"])
                    .unwrap_or_else(|| "unknown".into()),
                name: payload_str(&payload, &["name", "toolName"]).unwrap_or_default(),
                input_json: payload
                    .get("input")
                    .or_else(|| payload.get("arguments"))
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            }),
            "tool_call_end" => Some(PlatformEvent::ToolCallEnd {
                call_id: payload_str(&payload, &["call_id", "toolCallId", "id"])
                    .unwrap_or_else(|| "unknown".into()),
                output_json: payload
                    .get("output")
                    .or_else(|| payload.get("result"))
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
            }),
            "usage" => {
                let nested = payload
                    .get("usage")
                    .or_else(|| payload.get("cumulativeUsage"))
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                Some(PlatformEvent::Usage {
                    input_tokens: payload_u64(&nested, &["input_tokens", "inputTokens", "promptTokens"])
                        .or_else(|| payload_u64(&payload, &["input_tokens", "inputTokens"])),
                    output_tokens: payload_u64(
                        &nested,
                        &["output_tokens", "outputTokens", "completionTokens"],
                    )
                    .or_else(|| payload_u64(&payload, &["output_tokens", "outputTokens"])),
                    context_used: payload_u64(&payload, &["used"]),
                    context_size: payload_u64(&payload, &["size"]),
                    cache_read_tokens: payload_u64(
                        &nested,
                        &["cachedReadTokens", "cache_read_tokens"],
                    ),
                    cache_write_tokens: payload_u64(
                        &nested,
                        &["cachedWriteTokens", "cache_write_tokens"],
                    ),
                })
            }
            "permission_request" => Some(PlatformEvent::PermissionRequest {
                request_id: payload_str(&payload, &["request_id", "id"])
                    .unwrap_or_else(|| "unknown".into()),
                detail: payload_str(&payload, &["detail", "message"]).unwrap_or_default(),
            }),
            "session_notice" => Some(PlatformEvent::SessionNotice {
                code: payload_str(&payload, &["code", "kind", "name"])
                    .unwrap_or_else(|| name.to_string()),
                message: payload_str(&payload, &["message", "detail", "text", "reason"])
                    .unwrap_or_else(|| {
                        format!("Vendor reported `{name}` (context may have been compacted or truncated).")
                    }),
            }),
            "turn_end" => Some(PlatformEvent::TurnEnd),
            "turn_error" => Some(PlatformEvent::TurnError {
                message: payload_str(&payload, &["message", "error"]).unwrap_or_default(),
            }),
            _ => {
                tracing::debug!(from = name, to, "dropping unmapped projection target");
                None
            }
        }
    }
}

fn payload_str(payload: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(v) = payload.get(*key)
            && let Some(s) = v.as_str()
        {
            return Some(s.to_string());
        }
    }
    None
}

fn payload_u64(payload: &serde_json::Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(v) = payload.get(*key).and_then(|x| x.as_u64()) {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::projection_cfg::{EventMap, ProjectionConfig, ProjectionMaps};

    #[test]
    fn default_named_chunk_projects() {
        let p = Projector::new(&ProjectionConfig::default());
        let ev = p
            .project(VendorEvent::Named {
                name: "agent_message_chunk".into(),
                payload: serde_json::json!({"text": "hi"}),
            })
            .unwrap();
        assert_eq!(
            ev,
            PlatformEvent::TextDelta {
                text: "hi".into()
            }
        );
    }

    #[test]
    fn profile_override_wins() {
        let cfg = ProjectionConfig {
            schema_version: 1,
            maps: ProjectionMaps {
                event: vec![EventMap {
                    from: "agent_message_chunk".into(),
                    to: "reasoning_delta".into(),
                }],
                ..Default::default()
            },
        };
        let p = Projector::new(&cfg);
        let ev = p
            .project(VendorEvent::Named {
                name: "agent_message_chunk".into(),
                payload: serde_json::json!({"text": "think"}),
            })
            .unwrap();
        assert!(matches!(ev, PlatformEvent::ReasoningDelta { .. }));
    }
}
