//! What a Chat turn carries, and the words it hands the chat agent
//! (ADR-135 §9, C3/C5).
//!
//! Moved out of `chat_router/` so these facts outlive that module: the
//! router's Block B / Block C rendering is on its way out (C5), but "what did
//! this turn carry?" and "which round did the human pin?" are questions the
//! chat host keeps asking afterwards.
//!
//! One reader per question, deliberately tolerant at the wire: an older or
//! half-deployed Gateway costs the material, never the turn.

use acowork_core::protocol::{AttachmentLabel, ChatAttachmentMeta};
use serde_json::Value;

use crate::middleware::domain::agent::inbound::IntentEnvelope;

/// Attachment metadata cap per row.
pub const ATTACHMENT_META_MAX_BYTES: usize = 512;
/// Fixed truncation marker.
pub const TRUNCATION_SUFFIX: &str = "…[truncated]";
/// Stands in for an empty body when the turn carried files instead of words.
/// Fixed bytes on purpose: the decision log and the tests must be able to name
/// the exact shape a degenerate turn was routed with.
pub const ATTACHMENT_ONLY_PLACEHOLDER: &str = "(no text — the message is its attachments)";

/// True when the surface is a group (`user_group`, `project_group`, or an
/// unknown kind).
pub fn is_group_surface(chat_kind: &str) -> bool {
    !chat_kind.trim().eq_ignore_ascii_case("user_agent")
}

/// The one answer to "does this turn carry anything at all?".
///
/// Words, an uploaded file, or a named reference. Two consumers ask it — the
/// routing gate (a turn with no content is not worth a router call) and Block C
/// (a turn with content and no words is a normal turn, not a blank one) — and
/// they must not answer separately, or the gate can wave through a turn the
/// prompt then renders as an empty message.
pub(crate) fn turn_has_content(
    user_message: &str,
    uploads: &[ChatAttachmentMeta],
    refs: &[AttachmentLabel],
) -> bool {
    !user_message.trim().is_empty() || !uploads.is_empty() || !refs.is_empty()
}

/// Entries joined by `, ` and capped at [`ATTACHMENT_META_MAX_BYTES`]. An
/// entry that does not fit is dropped whole, so a line never ends mid-entry.
///
/// One loop for both attachment lists: the cap is a prompt-budget rule, not a
/// property of either arm, and two copies of it start disagreeing the moment
/// one of them is retuned.
pub(crate) fn join_capped(entries: impl Iterator<Item = String>) -> Option<String> {
    let mut out = String::new();
    for entry in entries {
        let entry = if out.is_empty() {
            entry
        } else {
            format!(", {entry}")
        };
        if out.len() + entry.len() > ATTACHMENT_META_MAX_BYTES {
            break;
        }
        out.push_str(&entry);
    }
    (!out.is_empty()).then_some(out)
}

/// `report.pdf (application/pdf, 12KB), screenshot.png (image/png, 340KB)` —
/// the files this turn's human uploaded into the conversation.
pub(crate) fn attachments_line(attachments: &[ChatAttachmentMeta]) -> Option<String> {
    join_capped(attachments.iter().map(|att| {
        format!(
            "{} ({}, {})",
            sanitize_inline(&att.filename),
            sanitize_inline(&att.mime),
            human_size(att.size)
        )
    }))
}

/// `900B` / `12KB` / `3.4MB` — deterministic, no locale.
pub fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{}KB", bytes / 1024)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Replace newlines/tabs inside a one-line field so a filename cannot forge
/// a second logical line.
pub(crate) fn sanitize_inline(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// A Chat Router turn is a human `user_message` delivered from a Chat
/// session (design 27 §5.4.4). Everything else — PM task dispatches
/// (keyed on the task conversation), cross-agent requests, responses,
/// cron triggers — keeps the deterministic route. The eligibility comes
/// from the origin policy table, not a kind-string comparison.
///
/// Returns the message text to route. `Some("")` is legitimate: an
/// attachment-only message still has to be routed.
pub(crate) fn chat_turn_text(envelope: &IntentEnvelope) -> Option<String> {
    if !acowork_core::intent::TurnOrigin::parse(&envelope.kind)
        .policy()
        .router_eligible
        || envelope.source_chat_session_id.is_empty()
    {
        return None;
    }
    let text = envelope
        .params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // A turn with nothing typed still has to be routed when it carries
    // something, and the question has one owner ([`turn_has_content`]) — the
    // same one Block C answers, so the gate cannot
    // wave through a turn the prompt then renders as an empty message.
    // `chat_attachment_ids` keeps one extra vote on top: an older or
    // half-deployed Gateway sends ids without the `chat_attachments` metadata
    // param (see [`turn_attachments`]), and dropping a turn for want of a name
    // is a lost message.
    let uploads = turn_attachments(envelope);
    let refs = turn_refs(envelope);
    if !turn_has_content(&text, &uploads, &refs)
        && envelope.chat_attachment_ids.is_empty()
    {
        return None;
    }
    Some(text)
}

/// ADR-135 §9 (C3): the human's turn as the **chat host** receives it — the
/// same material Block C handed the router the switch replaces.
///
/// One list has no native carrier on a chat-host session turn, so it rides the
/// message text exactly as the router rendered it: uploaded files
/// (`params.chat_attachments`) — the bytes never leave the Gateway, so the
/// model gets their names and sizes and can ask.
///
/// Workspace references (`params.attached_items`) are **not** repeated here —
/// they ride the turn natively as `attached_items` and the session synthesizes
/// their content parts (images, path hints).
///
/// Lives beside [`chat_turn_text`] because the two move together when
/// `chat_router` is retired (C5).
pub(crate) fn chat_turn_prompt(envelope: &IntentEnvelope) -> Option<String> {
    let mut text = chat_turn_text(envelope)?;
    if let Some(line) = attachments_line(&turn_attachments(envelope)) {
        text.push_str("\n[attachments] ");
        text.push_str(&line);
    }
    // ADR-138 §6.1: a 多 Bot 协作 turn carries its role in the same turn text —
    // never in the system prompt, which has to stay byte-stable for the
    // provider's prefix cache.
    if let Some(block) = panel_facts(envelope).as_ref().and_then(panel_block) {
        text.push('\n');
        text.push_str(&block);
    }
    Some(text)
}

/// The topic facts a 多 Bot 协作 delivery carries in `params.panel`
/// (ADR-138 §4 / §6.1). Data, never parsed back out of the prompt text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelFacts {
    /// The topic's root row: what identifies it, and the coordinate the
    /// Runtime's own reads and writes are filtered by.
    pub root: String,
    /// `host` or `participant` — who this turn is.
    pub role: String,
    /// The participants a host may name, in the order the human named them.
    pub roster: Vec<(String, String)>,
    pub round: u32,
    /// The soft hint — a suggestion, never a cap (ADR-138 D4).
    pub rounds_hint: u32,
    /// A conclusion is owed: the initiator asked for the topic to close.
    pub close: bool,
    /// The group's own collaboration rules, if it has any.
    pub prompt: String,
    pub host_label: String,
    pub initiator: String,
    pub root_body: String,
    /// ADR-138 D9: human-facing short code (`0` = none / legacy).
    pub topic_no: u32,
}

fn param_str(value: Option<&Value>, key: &str) -> String {
    value
        .and_then(|v| v.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Read `params.panel`. `None` when the turn is not part of a topic — which is
/// every turn of every group whose switch is off.
pub fn panel_facts(envelope: &IntentEnvelope) -> Option<PanelFacts> {
    let panel = envelope
        .params
        .get(acowork_core::intent::chat_kinds::PANEL_PARAM)?;
    let role = param_str(Some(panel), "role");
    if role.is_empty() {
        return None;
    }
    let roster = panel
        .get("roster")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|entry| {
                    let id = entry.get("id").and_then(Value::as_str)?;
                    let label = entry.get("label").and_then(Value::as_str).unwrap_or(id);
                    Some((id.to_string(), label.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(PanelFacts {
        root: param_str(Some(panel), "root"),
        role,
        roster,
        round: panel.get("round").and_then(Value::as_u64).unwrap_or(1) as u32,
        rounds_hint: panel
            .get("rounds_hint")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        close: panel.get("close").and_then(Value::as_bool).unwrap_or(false),
        prompt: param_str(Some(panel), "prompt"),
        host_label: panel
            .get("host")
            .and_then(|h| h.get("label"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        initiator: param_str(Some(panel), "initiator"),
        root_body: param_str(Some(panel), "root_body"),
        topic_no: panel.get("topic_no").and_then(Value::as_u64).unwrap_or(0) as u32,
    })
}

/// The block a topic's turn carries (ADR-138 §6.2 / §6.3 / §6.4).
///
/// Pure and stable: no timestamp, no message id — the same facts always render
/// to the same bytes, so a cached prefix survives and a test can pin the text.
pub fn panel_block(facts: &PanelFacts) -> Option<String> {
    match facts.role.as_str() {
        "host" => Some(host_panel_block(facts)),
        "participant" => Some(participant_panel_block(facts)),
        _ => None,
    }
}

fn host_panel_block(facts: &PanelFacts) -> String {
    let mut out = if facts.topic_no > 0 {
        format!(
            "[主持模式] 你是议题 · {} 的主持（第 {} 轮",
            facts.topic_no,
            facts.round.max(1)
        )
    } else {
        format!(
            "[主持模式] 你是本议题的主持（第 {} 轮",
            facts.round.max(1)
        )
    };
    if facts.rounds_hint > 0 {
        out.push_str(&format!("，软性建议在第 {} 轮附近开始收敛", facts.rounds_hint));
    }
    out.push_str("）。\n");
    if !facts.roster.is_empty() {
        out.push_str("参与者：\n");
        for (id, label) in &facts.roster {
            out.push_str(&format!("- {} — {}\n", sanitize_inline(label), sanitize_inline(id)));
        }
    }
    out.push_str("规则：\n");
    out.push_str(
        "- 你必须先发表自己的实质观点（判断 / 取舍 / 风险），禁止只派发或只催问；开场第一轮尤其禁止空转主持，没有自己的看法就先想清楚再发言。\n",
    );
    out.push_str(
        "- 需要参与者发言时：在本轮写完自己的观点后，用开放问题调用 topic({action:\"invite\", participants:[...]})（可与本轮同一次回复一起发出，系统会等本轮气泡落库再投递）；participants 用下方名册的短名或 id，省略则邀请全体。禁止只在正文写「请两位」——正文 @ 不会投递。\n",
    );
    out.push_str(
        "- 禁止给参与者圈定讨论范围、预设结论或强加你的框架；邀请只抛议题与开放问题，让各方自由发挥，以便发现异同与亮点。\n",
    );
    out.push_str(
        "- invite 回执若有失败：再 invite 失败对象，或换一个仍然开放的问法后再 invite。\n",
    );
    out.push_str(
        "- 禁止一轮收口：正常流程至少 3 轮主持发言——第 1 轮发表观点并 invite 讨论；第 2 轮写汇总并用 topic({action:\"invite\"}) 发给名册全体（让大家看见异同与亮点），该回合禁止 conclude；第 3 轮写最终结论并同回合 topic({action:\"conclude\"})，该回合禁止再 invite。第 1 轮不得 conclude。\n",
    );
    if facts.rounds_hint > 0 {
        out.push_str(&format!(
            "- 软性可多谈几轮，靠近第 {} 轮再收敛，但不得少于上述三步；只写结论却不 conclude 算未结束。后续落地 / 交给 execute 等确认后另开，不要挂在本题上继续点名。\n",
            facts.rounds_hint
        ));
    } else {
        out.push_str(
            "- 软性可多谈几轮再收敛，但不得少于上述三步；只写结论却不 conclude 算未结束。后续落地 / 交给 execute 等确认后另开，不要挂在本题上继续点名。\n",
        );
    }
    out.push_str("- 不要邀请名单之外的任何人。\n");
    if facts.close {
        out.push_str(
            "- 发起人已要求收口：可跳过「再多谈几轮」与「汇总后再 invite 全体」；本轮须写出自己的判断 + 各方异同汇总（正文即可，不必再 invite），并同回合 topic({action:\"conclude\"})；禁止只派发。\n",
        );
    }
    if !facts.prompt.trim().is_empty() {
        out.push_str(&format!("- 群自定义协作规则：{}\n", facts.prompt.trim()));
    }
    out.push_str(
        "[同一群可能同时有多个议题] 收到哪条消息就答哪条；不同发信人的问题分别回应，\
不要把两个议题混成一段；本轮只涉及一个议题时不要接另一个的话头；\
拿不准归属时按发信人和话题就近作答，不要合并。",
    );
    out
}

fn participant_panel_block(facts: &PanelFacts) -> String {
    let mut out = String::from("[参与者模式] ");
    if !facts.initiator.is_empty() {
        out.push_str(&format!("群成员 {} 发起了这个议题，", sanitize_inline(&facts.initiator)));
    }
    let host = if facts.host_label.is_empty() {
        "主持人"
    } else {
        facts.host_label.as_str()
    };
    out.push_str(&format!("主持 {} 点了你的名。\n", sanitize_inline(host)));
    out.push_str(
        "按议题自由发表你的看法与理由；不必屈从主持的框架或预设范围——发现不同角度、风险与亮点正是你被点名的原因。不要 @ 任何人（包括主持和自己）——点名不产生任何投递。\n",
    );
    if !facts.root_body.trim().is_empty() {
        out.push_str(&format!("原始问题：{}\n", facts.root_body.trim()));
    }
    // The host's own question is this turn's message: naming it beats repeating it.
    out.push_str("本条消息正文就是主持人这一轮抛给你的问题（可作参考，不是框死你的边界）。");
    out
}

/// This turn's own attachment metadata — what the human actually attached.
///
/// Deliberately tolerant: the Gateway only started sending `chat_attachments`
/// alongside `chat_attachment_ids`, so an older (or half-deployed) Gateway
/// yields an empty list. A turn routed without the file list is a worse
/// decision; a turn that fails to run because of it is a lost message.
///
/// The single reader of the param: the Block C renderer, the decision log and
/// the degraded route's brief all go through here, so "does this turn have
/// files?" has exactly one answer.
pub(crate) fn turn_attachments(
    envelope: &IntentEnvelope,
) -> Vec<acowork_core::protocol::ChatAttachmentMeta> {
    envelope
        .params
        .get(acowork_core::protocol::CHAT_ATTACHMENTS_PARAM)
        .and_then(|v| {
            serde_json::from_value::<Vec<acowork_core::protocol::ChatAttachmentMeta>>(v.clone())
                .ok()
        })
        .unwrap_or_default()
        .into_iter()
        // Per-field serde defaults mean a wrong-shaped element parses into an
        // entry describing nothing. Drop those: Block C must never claim "there
        // is a file" with no name to name it by, and the decision log's count
        // must mean files, not array slots.
        .filter(|a: &acowork_core::protocol::ChatAttachmentMeta| {
            !a.filename.is_empty() || !a.mime.is_empty()
        })
        .collect()
}

/// Workspace references this turn carries — the ADR-046 `attached_items` arm
/// the composer stamped into `params_json`.
///
/// This is the second of the two lists a Chat turn can arrive with, and the
/// router used to read only the first. A "add to chat" reference rides on
/// `attached_items` and never on `chat_attachments` (the Gateway cannot read a
/// node path to describe it), so a message whose whole content was a reference
/// was routed as an empty one and answered with "you attached nothing" while
/// the UI showed the file. Same blindness, one missing reader.
///
/// Projected through [`AttachmentLabel`], the identical type the Chat row
/// stores and the desktop renders, so the model, the transcript and the chip
/// cannot drift apart.
pub(crate) fn turn_refs(envelope: &IntentEnvelope) -> Vec<acowork_core::protocol::AttachmentLabel> {
    crate::middleware::domain::agent::intent_turn::attached_items_from_params(&envelope.params)
        .unwrap_or_default()
        .iter()
        .filter_map(acowork_core::protocol::AttachmentLabel::from_item)
        .collect()
}

/// Is this envelope a turn the chat agent takes? Pure shape test — no disk, no
/// lock. The chat host carries the human's words and the files the composer
/// uploaded; anything else (PM dispatches, agent-agent intents, responses,
/// cron) keeps the deterministic route.
pub fn is_chat_turn(envelope: &IntentEnvelope) -> bool {
    chat_turn_text(envelope).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An envelope of the real wire shape (every field but from/action/params
    /// is `#[serde(default)]`), so a producer-side rename cannot hide here.
    fn envelope(params: Value) -> IntentEnvelope {
        serde_json::from_value(serde_json::json!({
            "from": "user-1",
            "action": "chat",
            "params": params,
            "message_id": "m-1",
            "chat_row_id": "h1",
            "source_chat_session_id": "chat-1",
            "kind": "user_message",
        }))
        .unwrap()
    }

    fn host_turn(close: bool, prompt: &str) -> IntentEnvelope {
        envelope(serde_json::json!({
            "message": "@peer 你怎么看？",
            "chat_kind": "group_panel_host",
            "panel": {
                "root": "root-1",
                "role": "host",
                "roster": [{"id": "peer", "label": "Beta"}],
                "round": 1,
                "rounds_hint": 4,
                "close": close,
                "prompt": prompt,
                "topic_no": 12,
            },
        }))
    }

    fn participant_turn() -> IntentEnvelope {
        envelope(serde_json::json!({
            "message": "这个方案怎么定？",
            "chat_kind": "group_panel_participant",
            "panel": {
                "root": "root-1",
                "role": "participant",
                "round": 1,
                "host": {"id": "host", "label": "Alpha"},
                "initiator": "user-1",
                "root_body": "我们该用哪个存储？",
            },
        }))
    }

    #[test]
    fn a_host_turn_carries_its_role_round_and_rules() {
        let text = chat_turn_prompt(&host_turn(false, "")).unwrap();
        assert!(text.starts_with("@peer 你怎么看？\n[主持模式]"), "{text}");
        assert!(text.contains("议题 · 12"), "{text}");
        assert!(text.contains("第 1 轮"), "{text}");
        assert!(text.contains("软性建议在第 4 轮附近开始收敛"), "{text}");
        assert!(text.contains("- Beta — peer"), "{text}");
        assert!(text.contains("topic({action:\"invite\""), "{text}");
        assert!(text.contains("正文 @ 不会投递"), "{text}");
        assert!(text.contains("必须先发表自己的实质观点"), "{text}");
        assert!(text.contains("禁止给参与者圈定讨论范围"), "{text}");
        assert!(text.contains("禁止一轮收口"), "{text}");
        assert!(text.contains("至少 3 轮主持发言"), "{text}");
        assert!(text.contains("第 1 轮不得 conclude"), "{text}");
        assert!(text.contains("发给名册全体"), "{text}");
        assert!(text.contains("靠近第 4 轮再收敛"), "{text}");
        assert!(text.contains("topic({action:\"conclude\"})"), "{text}");
        assert!(text.contains("该回合禁止再 invite"), "{text}");
        assert!(
            !text.contains("群自定义协作规则"),
            "no group rules unless the group wrote some: {text}"
        );
        assert!(text.contains("同一群可能同时有多个议题"), "{text}");
        // Deterministic: the same facts render the same bytes.
        assert_eq!(text, chat_turn_prompt(&host_turn(false, "")).unwrap());
    }

    #[test]
    fn a_close_request_tells_the_host_a_conclusion_is_owed() {
        let text = chat_turn_prompt(&host_turn(true, "先给风险再给结论")).unwrap();
        assert!(text.contains("发起人已要求收口"), "{text}");
        assert!(text.contains("可跳过「再多谈几轮」"), "{text}");
        assert!(text.contains("不必再 invite"), "{text}");
        assert!(text.contains("群自定义协作规则：先给风险再给结论"), "{text}");
    }

    #[test]
    fn a_participant_turn_answers_the_host_only() {
        let text = chat_turn_prompt(&participant_turn()).unwrap();
        assert!(text.starts_with("这个方案怎么定？\n[参与者模式]"), "{text}");
        assert!(text.contains("群成员 user-1 发起了这个议题"), "{text}");
        assert!(text.contains("主持 Alpha 点了你的名"), "{text}");
        assert!(text.contains("不要 @ 任何人"), "{text}");
        assert!(text.contains("不必屈从主持的框架"), "{text}");
        assert!(text.contains("原始问题：我们该用哪个存储？"), "{text}");
    }

    #[test]
    fn a_turn_outside_a_topic_is_byte_identical_to_the_old_prompt() {
        let envelope = envelope(serde_json::json!({
            "message": "大家好",
            "chat_kind": "project_group",
        }));
        assert_eq!(chat_turn_prompt(&envelope).unwrap(), "大家好");
        assert_eq!(panel_facts(&envelope), None);
    }
}
