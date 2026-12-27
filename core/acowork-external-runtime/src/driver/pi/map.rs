//! Pi RPC event records → [`VendorEvent`].

use crate::event::VendorEvent;
use serde_json::Value;

pub fn map_pi_record(type_name: &str, raw: &Value) -> Vec<VendorEvent> {
    match type_name {
        "message_update" => map_message_update(raw),
        "tool_execution_start" => {
            let call_id = raw
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let name = raw
                .get("toolName")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let input_json = raw
                .get("args")
                .map(|a| a.to_string())
                .unwrap_or_else(|| "{}".into());
            vec![VendorEvent::ToolCallBegin {
                call_id,
                name,
                input_json,
            }]
        }
        "tool_execution_end" => {
            let call_id = raw
                .get("toolCallId")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let output_json = raw
                .get("result")
                .or_else(|| raw.get("partialResult"))
                .map(|r| r.to_string())
                .unwrap_or_else(|| "{}".into());
            vec![VendorEvent::ToolCallEnd {
                call_id,
                output_json,
            }]
        }
        "agent_settled" => vec![VendorEvent::TurnEnd],
        other => vec![VendorEvent::Named {
            name: other.to_string(),
            payload: raw.clone(),
        }],
    }
}

fn map_message_update(raw: &Value) -> Vec<VendorEvent> {
    let Some(ev) = raw.get("assistantMessageEvent") else {
        return Vec::new();
    };
    let ev_type = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let delta = ev
        .get("delta")
        .and_then(|d| d.as_str())
        .unwrap_or("")
        .to_string();
    match ev_type {
        "text_delta" if !delta.is_empty() => vec![VendorEvent::TextDelta { text: delta }],
        "thinking_delta" if !delta.is_empty() => {
            vec![VendorEvent::ReasoningDelta { text: delta }]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_text_delta() {
        let ev = map_pi_record(
            "message_update",
            &json!({
                "assistantMessageEvent": { "type": "text_delta", "delta": "hi" }
            }),
        );
        assert_eq!(
            ev,
            vec![VendorEvent::TextDelta {
                text: "hi".into()
            }]
        );
    }

    #[test]
    fn maps_agent_settled() {
        assert_eq!(
            map_pi_record("agent_settled", &json!({})),
            vec![VendorEvent::TurnEnd]
        );
    }

    #[test]
    fn maps_tool_start_end() {
        let begin = map_pi_record(
            "tool_execution_start",
            &json!({ "toolCallId": "t1", "toolName": "bash", "args": { "cmd": "ls" } }),
        );
        assert!(matches!(
            &begin[..],
            [VendorEvent::ToolCallBegin { call_id, name, .. }]
                if call_id == "t1" && name == "bash"
        ));
        let end = map_pi_record(
            "tool_execution_end",
            &json!({ "toolCallId": "t1", "toolName": "bash", "result": { "ok": true } }),
        );
        assert!(matches!(
            &end[..],
            [VendorEvent::ToolCallEnd { call_id, .. }] if call_id == "t1"
        ));
    }
}
