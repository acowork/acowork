//! The routing judgement's pure core: prompt, request body, verdict (ADR-137
//! D3 / D4 / D6).
//!
//! Nothing here touches the network or Gateway state. Everything is a value
//! in, a value out — which is what makes the two rules that matter testable on
//! their own: the **fixed part of the prompt cannot be edited** (a group only
//! appends notes), and a **verdict must hit the candidate list** or it is
//! "nobody", never a correction.

use acowork_core::intent::chat_kinds::ROUTE_DEFAULT_PROMPT;
use serde_json::{Value, json};

/// One agent the judgement may pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteCandidate {
    pub agent_instance_id: String,
    /// Display name as the group knows it.
    pub label: String,
    /// One line about what this agent is for.
    pub blurb: String,
}

/// One row of the recent group log, as the model sees it: who spoke and what
/// they said. Nothing else — no coordinates, no attachment bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRow {
    pub from: String,
    pub body: String,
}

/// Everything one judgement is allowed to see. All three parts are bounded by
/// the caller ([`crate::middleware::domain::group_route::context`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JudgeInput {
    pub candidates: Vec<RouteCandidate>,
    /// Oldest first.
    pub window: Vec<WindowRow>,
    pub utterance: String,
    /// The group's own routing notes (ADR-137 D3); `None` = built-in default.
    pub group_notes: Option<String>,
}

/// What the model decided. `None` is a real answer — "this is not for a bot" —
/// not a failure, and it produces no card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Target {
        agent_instance_id: String,
        why: String,
    },
    None {
        why: String,
        /// The model named somebody outside the candidate list and the
        /// whitelist turned that into "nobody" (as opposed to the model itself
        /// answering `null`). The audit tells the two apart (ADR-137 D9).
        off_list: bool,
    },
}

/// Why no verdict could be read. Every variant is a silent skip (ADR-137 D10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictError {
    NoContent,
    NotJson,
    ShapeMismatch,
}

/// The rationale is one line on a card, not a report.
pub const WHY_MAX_CHARS: usize = 120;

/// The system instruction: the built-in prompt, then the candidate list
/// (injected by the system — a group never writes bot names), then the group's
/// notes. The order is fixed; only the last part is editable.
pub fn assemble_system(input: &JudgeInput) -> String {
    let mut out = String::from(ROUTE_DEFAULT_PROMPT);
    out.push_str("\n\n候选名单（instance id — 名字：画像）：\n");
    for c in &input.candidates {
        out.push_str(&format!(
            "- {} — {}：{}\n",
            c.agent_instance_id, c.label, c.blurb
        ));
    }
    out.push_str("\n群补充说明：\n");
    match input.group_notes.as_deref().map(str::trim) {
        Some(notes) if !notes.is_empty() => out.push_str(notes),
        _ => out.push_str("（无）"),
    }
    out
}

/// The one `chat/completions` request: a system instruction and a single user
/// message carrying the window and the sentence as **data**.
pub fn build_request(model: &str, input: &JudgeInput) -> Value {
    let mut user = String::from("最近的群聊记录（由旧到新）：\n");
    for row in &input.window {
        user.push_str(&format!("[{}] {}\n", row.from, row.body));
    }
    user.push_str("\n本条消息：\n");
    user.push_str(&input.utterance);
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": assemble_system(input) },
            { "role": "user", "content": user }
        ],
        "stream": false,
        "temperature": 0,
        "max_tokens": 512,
    })
}

/// Read the verdict out of a `chat/completions` response.
///
/// A `target` that is not a candidate is `Verdict::None` — the whitelist is
/// structural (ADR-137 D4): the model cannot name somebody who is not in the
/// group, and a near-miss is never "corrected".
pub fn parse_verdict(body: &Value, candidates: &[RouteCandidate]) -> Result<Verdict, VerdictError> {
    let text = content_text(body).ok_or(VerdictError::NoContent)?;
    let value = parse_json_object(&text).ok_or(VerdictError::NotJson)?;
    let why = value
        .get("why")
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(WHY_MAX_CHARS)
        .collect::<String>();
    let target = value.get("target");
    if target.is_none() || matches!(target, Some(Value::Null)) {
        return Ok(Verdict::None { why, off_list: false });
    }
    match target.and_then(Value::as_str) {
        Some(id) if candidates.iter().any(|c| c.agent_instance_id == id) => {
            Ok(Verdict::Target {
                agent_instance_id: id.to_string(),
                why,
            })
        }
        // A string that names nobody in the list: the same answer as `null`.
        Some(_) => Ok(Verdict::None { why, off_list: true }),
        None => Err(VerdictError::ShapeMismatch),
    }
}

/// The assistant message's text, in either content shape providers use.
fn content_text(body: &Value) -> Option<String> {
    match body.pointer("/choices/0/message/content")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
        ),
        _ => None,
    }
}

/// The JSON object inside a model's answer, tolerating a ``` fence around it.
fn parse_json_object(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Some(v);
    }
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    serde_json::from_str::<Value>(&text[start..=end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates() -> Vec<RouteCandidate> {
        vec![
            RouteCandidate {
                agent_instance_id: "inst-pm".into(),
                label: "PM".into(),
                blurb: "需求与排期".into(),
            },
            RouteCandidate {
                agent_instance_id: "inst-data".into(),
                label: "分析师".into(),
                blurb: "数据问题".into(),
            },
        ]
    }

    fn input(notes: Option<&str>) -> JudgeInput {
        JudgeInput {
            candidates: candidates(),
            window: vec![WindowRow {
                from: "inst-pm".into(),
                body: "排期已更新".into(),
            }],
            utterance: "上周的转化率是多少".into(),
            group_notes: notes.map(str::to_string),
        }
    }

    fn response(text: &str) -> Value {
        json!({ "choices": [{ "message": { "role": "assistant", "content": text } }] })
    }

    /// The fixed part is the ADR appendix, verbatim, and always comes first.
    #[test]
    fn the_system_prompt_is_fixed_rules_then_candidates_then_notes() {
        let system = assemble_system(&input(Some("数据问题找分析师")));
        assert!(system.starts_with(ROUTE_DEFAULT_PROMPT), "the built-in rules lead");
        assert!(system.contains("- inst-data — 分析师：数据问题"), "candidates are injected");
        assert!(system.contains("群补充说明：\n数据问题找分析师"));
        assert!(assemble_system(&input(None)).ends_with("群补充说明：\n（无）"));
        // Candidates are not repeated as editable text: a group cannot name
        // bots in its notes and expect them to be candidates.
        assert!(system.matches("inst-data").count() == 1);
    }

    #[test]
    fn the_request_carries_one_system_and_one_user_message() {
        let body = build_request("m-1", &input(None));
        assert_eq!(body["model"], "m-1");
        assert_eq!(body["stream"], false);
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        let user = messages[1]["content"].as_str().unwrap();
        assert!(user.contains("[inst-pm] 排期已更新"));
        assert!(user.ends_with("上周的转化率是多少"));
    }

    #[test]
    fn a_verdict_must_name_a_candidate() {
        let ok = parse_verdict(
            &response(r#"{"target":"inst-data","why":"这是一句数据问题"}"#),
            &candidates(),
        )
        .unwrap();
        assert_eq!(
            ok,
            Verdict::Target {
                agent_instance_id: "inst-data".into(),
                why: "这是一句数据问题".into()
            }
        );
        // `null` is the model's own "nobody"; a stranger and a misspelling
        // are "nobody" by the whitelist — never a guess.
        assert!(matches!(
            parse_verdict(&response(r#"{"target":null,"why":"x"}"#), &candidates()),
            Ok(Verdict::None { off_list: false, .. })
        ));
        for text in [
            r#"{"target":"inst-ghost","why":"x"}"#,
            r#"{"target":"inst-dat","why":"x"}"#,
        ] {
            assert!(
                matches!(
                    parse_verdict(&response(text), &candidates()),
                    Ok(Verdict::None { off_list: true, .. })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn an_unreadable_answer_is_an_error_not_a_guess() {
        assert_eq!(
            parse_verdict(&response("抱歉，我无法判断"), &candidates()).unwrap_err(),
            VerdictError::NotJson
        );
        assert_eq!(
            parse_verdict(&response(r#"{"target":42}"#), &candidates()).unwrap_err(),
            VerdictError::ShapeMismatch
        );
        assert_eq!(
            parse_verdict(&json!({ "choices": [] }), &candidates()).unwrap_err(),
            VerdictError::NoContent
        );
        // A fenced answer still parses, and `why` is capped at one line.
        let fenced = response("```json\n{\"target\":\"inst-pm\",\"why\":\"很长的理由\"}\n```");
        assert!(matches!(parse_verdict(&fenced, &candidates()), Ok(Verdict::Target { .. })));
        let long = "长".repeat(WHY_MAX_CHARS + 40);
        match parse_verdict(&response(&format!(r#"{{"target":"inst-pm","why":"{long}"}}"#)), &candidates()).unwrap() {
            Verdict::Target { why, .. } => assert_eq!(why.chars().count(), WHY_MAX_CHARS),
            other => panic!("{other:?}"),
        }
        // Unknown keys are ignored.
        assert!(matches!(
            parse_verdict(
                &response(r#"{"target":"inst-pm","why":"ok","confidence":0.9}"#),
                &candidates()
            ),
            Ok(Verdict::Target { .. })
        ));
    }
}
