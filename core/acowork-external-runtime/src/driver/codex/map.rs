//! Codex app-server notification → [`VendorEvent`].

use crate::event::VendorEvent;
use serde_json::Value;

/// Map one Codex notification method + params into zero or more vendor events.
pub fn map_codex_notification(method: &str, params: &Value) -> Vec<VendorEvent> {
    match method {
        "item/agentMessage/delta" => {
            let text = params
                .get("delta")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            if text.is_empty() {
                Vec::new()
            } else {
                vec![VendorEvent::TextDelta { text }]
            }
        }
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
            let text = params
                .get("delta")
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            if text.is_empty() {
                Vec::new()
            } else {
                vec![VendorEvent::ReasoningDelta { text }]
            }
        }
        "item/started" => {
            let item = params.get("item").unwrap_or(params);
            let item_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if item_type.contains("command") || item_type.contains("tool") || item_type == "commandExecution" {
                let call_id = item
                    .get("id")
                    .and_then(|i| i.as_str())
                    .or_else(|| params.get("itemId").and_then(|i| i.as_str()))
                    .unwrap_or("tool")
                    .to_string();
                let name = item
                    .get("command")
                    .and_then(|c| c.as_str())
                    .or_else(|| item.get("name").and_then(|n| n.as_str()))
                    .unwrap_or(item_type)
                    .to_string();
                vec![VendorEvent::ToolCallBegin {
                    call_id,
                    name,
                    input_json: item.to_string(),
                }]
            } else {
                Vec::new()
            }
        }
        "item/completed" => {
            let item = params.get("item").unwrap_or(params);
            let item_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
            if item_type.contains("command") || item_type.contains("tool") || item_type == "commandExecution" {
                let call_id = item
                    .get("id")
                    .and_then(|i| i.as_str())
                    .or_else(|| params.get("itemId").and_then(|i| i.as_str()))
                    .unwrap_or("tool")
                    .to_string();
                vec![VendorEvent::ToolCallEnd {
                    call_id,
                    output_json: item.to_string(),
                }]
            } else {
                Vec::new()
            }
        }
        m if m.contains("compact") || m.contains("truncat") => {
            vec![VendorEvent::SessionNotice {
                code: method.to_string(),
                message: params
                    .get("message")
                    .or_else(|| params.get("detail"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex compacted or truncated context.")
                    .to_string(),
            }]
        }
        "turn/completed" => {
            let status = params
                .get("turn")
                .and_then(|t| t.get("status"))
                .and_then(|s| s.as_str())
                .or_else(|| params.get("status").and_then(|s| s.as_str()))
                .unwrap_or("completed");
            match status {
                "completed" | "success" | "" => vec![VendorEvent::TurnEnd],
                "failed" | "error" | "interrupted" | "cancelled" | "canceled" => {
                    vec![VendorEvent::TurnError {
                        message: format!("codex turn {status}"),
                    }]
                }
                other => vec![VendorEvent::TurnError {
                    message: format!("codex turn ended with status `{other}`"),
                }],
            }
        }
        "error" => {
            let message = params
                .get("error")
                .and_then(|e| e.get("message").or(Some(e)))
                .and_then(|m| m.as_str())
                .or_else(|| params.get("message").and_then(|m| m.as_str()))
                .unwrap_or("codex error")
                .to_string();
            vec![VendorEvent::TurnError { message }]
        }
        other => vec![VendorEvent::Named {
            name: other.to_string(),
            payload: params.clone(),
        }],
    }
}

pub fn read_thread_id(result: &Value) -> Option<String> {
    result
        .get("thread")
        .and_then(|t| t.get("id"))
        .and_then(|i| i.as_str())
        .map(str::to_string)
        .or_else(|| {
            result
                .get("threadId")
                .and_then(|i| i.as_str())
                .map(str::to_string)
        })
        .or_else(|| result.get("id").and_then(|i| i.as_str()).map(str::to_string))
}

/// Model id from `thread/start` / `thread/resume` result (Status read-only).
pub fn read_thread_model(result: &Value) -> Option<String> {
    result
        .get("thread")
        .and_then(|t| {
            t.get("model")
                .or_else(|| t.get("modelId"))
                .and_then(|m| m.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            result
                .get("model")
                .and_then(|m| m.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

pub fn read_turn_id(value: &Value) -> Option<String> {
    value
        .get("turn")
        .and_then(|t| t.get("id"))
        .and_then(|i| i.as_str())
        .map(str::to_string)
        .or_else(|| {
            value
                .get("turnId")
                .and_then(|i| i.as_str())
                .map(str::to_string)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_agent_message_delta() {
        let ev = map_codex_notification(
            "item/agentMessage/delta",
            &json!({ "delta": "hello" }),
        );
        assert_eq!(
            ev,
            vec![VendorEvent::TextDelta {
                text: "hello".into()
            }]
        );
    }

    #[test]
    fn maps_turn_completed() {
        let ev = map_codex_notification(
            "turn/completed",
            &json!({ "turn": { "id": "t1", "status": "completed" } }),
        );
        assert_eq!(ev, vec![VendorEvent::TurnEnd]);
    }

    #[test]
    fn maps_turn_failed() {
        let ev = map_codex_notification(
            "turn/completed",
            &json!({ "turn": { "id": "t1", "status": "failed" } }),
        );
        assert!(matches!(
            &ev[..],
            [VendorEvent::TurnError { message }] if message.contains("failed")
        ));
    }

    #[test]
    fn reads_thread_id_shapes() {
        assert_eq!(
            read_thread_id(&json!({ "thread": { "id": "abc" } })).as_deref(),
            Some("abc")
        );
        assert_eq!(
            read_thread_id(&json!({ "threadId": "xyz" })).as_deref(),
            Some("xyz")
        );
    }

    #[test]
    fn reads_thread_model() {
        assert_eq!(
            read_thread_model(&json!({ "thread": { "id": "t", "model": "gpt-5" } })).as_deref(),
            Some("gpt-5")
        );
        assert_eq!(
            read_thread_model(&json!({ "thread": { "id": "t" } })),
            None
        );
    }
}
