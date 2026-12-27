//! Claude stream-json NDJSON frames → [`VendorEvent`].

use crate::event::VendorEvent;
use serde_json::Value;

pub fn map_claude_frame(frame: &Value) -> Vec<VendorEvent> {
    let typ = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match typ {
        "stream_event" => map_stream_event(frame.get("event").unwrap_or(&Value::Null)),
        "assistant" => map_assistant(frame),
        "result" => {
            if frame.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false) {
                let message = frame
                    .get("result")
                    .and_then(|r| r.as_str())
                    .or_else(|| frame.get("subtype").and_then(|s| s.as_str()))
                    .unwrap_or("claude turn error")
                    .to_string();
                vec![VendorEvent::TurnError { message }]
            } else {
                vec![VendorEvent::TurnEnd]
            }
        }
        other => vec![VendorEvent::Named {
            name: other.to_string(),
            payload: frame.clone(),
        }],
    }
}

fn map_stream_event(event: &Value) -> Vec<VendorEvent> {
    let ev_type = event.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match ev_type {
        "content_block_delta" => {
            let delta = event.get("delta").unwrap_or(&Value::Null);
            let delta_type = delta.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let text = delta
                .get("text")
                .or_else(|| delta.get("thinking"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            if text.is_empty() {
                return Vec::new();
            }
            match delta_type {
                "text_delta" => vec![VendorEvent::TextDelta {
                    text: text.to_string(),
                }],
                "thinking_delta" => vec![VendorEvent::ReasoningDelta {
                    text: text.to_string(),
                }],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

fn map_assistant(frame: &Value) -> Vec<VendorEvent> {
    let mut out = Vec::new();
    let content = frame
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_array());
    let Some(blocks) = content else {
        return out;
    };
    for block in blocks {
        let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
        match btype {
            "text" => {
                if let Some(text) = block.get("text").and_then(|t| t.as_str())
                    && !text.is_empty()
                {
                    out.push(VendorEvent::TextDelta {
                        text: text.to_string(),
                    });
                }
            }
            "tool_use" => {
                let call_id = block
                    .get("id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("tool")
                    .to_string();
                let input_json = block
                    .get("input")
                    .map(|i| i.to_string())
                    .unwrap_or_else(|| "{}".into());
                out.push(VendorEvent::ToolCallBegin {
                    call_id,
                    name,
                    input_json,
                });
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_text_delta_stream() {
        let frame = json!({
            "type": "stream_event",
            "event": {
                "type": "content_block_delta",
                "delta": { "type": "text_delta", "text": "hi" }
            }
        });
        assert_eq!(
            map_claude_frame(&frame),
            vec![VendorEvent::TextDelta {
                text: "hi".into()
            }]
        );
    }

    #[test]
    fn maps_result_end() {
        let frame = json!({ "type": "result", "subtype": "success", "is_error": false });
        assert_eq!(map_claude_frame(&frame), vec![VendorEvent::TurnEnd]);
    }

    #[test]
    fn maps_assistant_tool_use() {
        let frame = json!({
            "type": "assistant",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": "t1",
                    "name": "Bash",
                    "input": { "command": "ls" }
                }]
            }
        });
        let ev = map_claude_frame(&frame);
        assert!(matches!(
            &ev[..],
            [VendorEvent::ToolCallBegin { call_id, name, .. }]
                if call_id == "t1" && name == "Bash"
        ));
    }
}
