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
    Some(text)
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

/// ADR-106 D6 levels 1–2: the execution session the **human** addressed this
/// turn, written by the Gateway when the message replies to a round's
/// reference row or names a session in the second-level `@`.
///
/// `None` means unaddressed — the only case in which a model may decide
/// anything. An addressed turn is delivered before the chat host is consulted,
/// because a guess that happens to agree with an address is still a guess, and a
/// guess that disagrees silently overrides the person who typed it.
///
/// An empty or blank value reads as absent: "addressed at nothing" and "not
/// addressed" must not diverge later, and a half-written key is the failure mode
/// this reader exists to survive.
pub fn addressed_session(envelope: &IntentEnvelope) -> Option<String> {
    envelope
        .params
        .get(acowork_core::protocol::TARGET_SESSION_PARAM)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// ADR-106 D6 level 3's precondition: the human named **this** agent.
///
/// The rule it gates — "one routable session in this chat, so continue it with
/// no model in the loop" — is deterministic and cheap, which is exactly why it
/// must not fire on a message nobody addressed. In a group the agent hears
/// everything; reading idle chatter as an `@` would open execution work on
/// sentences that were never aimed at anyone.
pub fn explicit_mention(envelope: &IntentEnvelope) -> bool {
    envelope
        .params
        .get(acowork_core::protocol::EXPLICIT_MENTION_PARAM)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// ADR-106 D6's cheap escape, read off a Chat turn: the human refused
/// continuation, so no session may be carried forward.
///
/// Absent and `false` mean the same thing here, which is why the Gateway writes
/// the key only when it is true. Skipping continuation is not "route
/// nowhere": the turn still reaches the chat host, or the deterministic route
/// when there is no chat host, where a new session may be opened.
pub fn force_new(envelope: &IntentEnvelope) -> bool {
    envelope
        .params
        .get(acowork_core::protocol::FORCE_NEW_PARAM)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}
