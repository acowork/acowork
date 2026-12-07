//! Message authorship — the one authority for "who said this".
//!
//! A [`ChatMessage`] carries only a `role`, and the runtime overloads `User`
//! for three different things: something a human typed, a notice the runtime
//! injected (shell-job completion, token-budget warning, inbound phone-home
//! data), and the compaction marker itself. Every consumer that needed to tell
//! them apart used to re-derive the distinction from the `name` string, and the
//! copies drifted: the `<user_intent>` fallback saw runtime notices as user
//! speech, the compaction transcript labelled them `[User]:`, and the level-5
//! retention plan could keep a notice as "the current user message".
//!
//! This module is the data-model layer for that distinction. It owns the
//! constants and the classification; consumers read [`ChatMessage::origin`] and
//! never compare `name` strings themselves.
//!
//! Note on the desktop composer's spill envelope ("This message was long …,
//! so it was saved to the workspace file …"): it is *user-authored*. It tells
//! the model where this turn's real text went and the file rides along as an
//! attachment, so it stays in [`MessageOrigin::UserAuthored`] by design.

use crate::providers::traits::{ChatMessage, MessageRole};

/// `name` carried by runtime-injected `User`-role rows. They occupy the `User`
/// role only because providers reject non-first `System` messages; nothing in
/// them is user speech.
pub const INJECTED_NOTICE_NAME: &str = "system";

/// `name` carried by the compaction marker row (see ADR-061 §8.2).
pub const COMPACTION_SUMMARY_NAME: &str = "compaction_summary";

/// `name` carried by the branch-index projection row (ADR-129).
///
/// The projection is the catalog of archived branches, rendered from
/// `index.jsonl` and injected as the first non-system message. It wears the
/// `User` role only because providers reject a non-first `System` row — a model
/// must read it as context, and the compaction transcript must never mistake it
/// for something a person said.
pub const BRANCH_INDEX_NAME: &str = "branch_index";

/// JSONL `metadata` key that remembers a row's authorship `name`.
///
/// The durable log stores the message `name` here so a reader can rebuild the
/// in-memory classification after a restart: the writer and the restorer must
/// agree on this string, and the failure mode when they do not is silent — the
/// notice comes back as ordinary user speech.
pub const AUTHORSHIP_NAME_META_KEY: &str = "name";

/// The authorship `name` a persisted `user` row carries in its `metadata`, or
/// `None` when the row is either not a `user` row or carries no name.
///
/// This is the durable-log counterpart of [`ChatMessage::origin`]: the JSONL
/// writer records the in-memory `name` under [`AUTHORSHIP_NAME_META_KEY`], and
/// every reader that has to decide "did a person write this row?" — the
/// restorer rebuilding history, the turn map deciding where an exchange
/// starts — must ask this function rather than re-spell the key or the value.
pub fn persisted_user_row_name<'a>(
    role: &str,
    metadata: Option<&'a serde_json::Value>,
) -> Option<&'a str> {
    if role != "user" {
        return None;
    }
    metadata?.get(AUTHORSHIP_NAME_META_KEY)?.as_str()
}

/// Who authored a message. Classification only — it never changes the wire
/// shape, so providers see exactly the same payload as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageOrigin {
    /// A real `System` prompt.
    System,
    /// Words a human put into the conversation (including the composer's own
    /// spill envelope, which speaks for them about this turn).
    UserAuthored,
    /// Runtime-generated row wearing the `User` role to reach the model.
    InjectedNotice,
    /// The compaction marker; carries `<summary>` + `<user_intent>`.
    CompactionMarker,
    /// The branch-index projection: the catalog of archived branches.
    BranchIndex,
    Assistant,
    Tool,
}

impl MessageOrigin {
    /// True only for messages a human authored — the sole source of
    /// `<user_intent>` content.
    pub fn is_user_authored(self) -> bool {
        matches!(self, MessageOrigin::UserAuthored)
    }
}

impl ChatMessage {
    /// Classify this message. The `name` markers win over the role because
    /// both marker kinds travel as `User`.
    pub fn origin(&self) -> MessageOrigin {
        match self.name.as_deref() {
            Some(COMPACTION_SUMMARY_NAME) => return MessageOrigin::CompactionMarker,
            Some(BRANCH_INDEX_NAME) => return MessageOrigin::BranchIndex,
            Some(INJECTED_NOTICE_NAME) => return MessageOrigin::InjectedNotice,
            _ => {}
        }
        match self.role {
            MessageRole::System => MessageOrigin::System,
            MessageRole::User => MessageOrigin::UserAuthored,
            MessageRole::Assistant => MessageOrigin::Assistant,
            MessageRole::Tool => MessageOrigin::Tool,
        }
    }

    /// True when this row is user speech — shorthand for
    /// `self.origin().is_user_authored()`.
    pub fn is_user_authored(&self) -> bool {
        self.origin().is_user_authored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn injected() -> ChatMessage {
        let mut m = ChatMessage::user("[shell job finished] job_id=sh-1");
        m.name = Some(INJECTED_NOTICE_NAME.to_string());
        m
    }

    #[test]
    fn a_plain_user_message_is_user_authored() {
        assert_eq!(ChatMessage::user("hello").origin(), MessageOrigin::UserAuthored);
        assert!(ChatMessage::user("hello").is_user_authored());
    }

    #[test]
    fn an_injected_notice_is_not_user_authored_even_though_it_wears_the_user_role() {
        let notice = injected();
        assert_eq!(notice.role, MessageRole::User);
        assert_eq!(notice.origin(), MessageOrigin::InjectedNotice);
        assert!(!notice.is_user_authored());
    }

    #[test]
    fn the_compaction_marker_is_never_user_authored() {
        let mut marker = ChatMessage::user("<summary>s</summary>");
        marker.name = Some(COMPACTION_SUMMARY_NAME.to_string());
        assert_eq!(marker.origin(), MessageOrigin::CompactionMarker);
        assert!(!marker.is_user_authored());
    }

    #[test]
    fn the_desktop_spill_envelope_counts_as_user_speech() {
        // Deliberate: the spill notice speaks for the human about this turn.
        let mut spill = ChatMessage::user(
            "This message was long (4.6 KB), so it was saved to the workspace file x.md",
        );
        spill.name = Some("user".to_string());
        assert_eq!(spill.origin(), MessageOrigin::UserAuthored);
    }

    #[test]
    fn system_assistant_and_tool_rows_keep_their_roles() {
        assert_eq!(
            ChatMessage {
                role: MessageRole::System,
                content: "you are".into(),
                ..Default::default()
            }
            .origin(),
            MessageOrigin::System
        );
        assert_eq!(
            ChatMessage {
                role: MessageRole::Assistant,
                content: "ok".into(),
                ..Default::default()
            }
            .origin(),
            MessageOrigin::Assistant
        );
        assert_eq!(
            ChatMessage::tool("toolu_1", "result").origin(),
            MessageOrigin::Tool
        );
    }

    #[test]
    fn a_persisted_notice_keeps_its_name() {
        let meta = serde_json::json!({ AUTHORSHIP_NAME_META_KEY: INJECTED_NOTICE_NAME });
        assert_eq!(
            persisted_user_row_name("user", Some(&meta)),
            Some(INJECTED_NOTICE_NAME)
        );
    }

    #[test]
    fn a_persisted_human_row_has_no_notice_name() {
        assert_eq!(persisted_user_row_name("user", None), None);
        let meta = serde_json::json!({ "turn_speaker": { "author": "alice" } });
        assert_eq!(persisted_user_row_name("user", Some(&meta)), None);
    }

    #[test]
    fn a_system_role_row_is_a_turn_part_not_a_notice() {
        // `role: "system"` rows are attachments / context refs / identity, a
        // different fact whose encoding is the role itself.
        let meta = serde_json::json!({ AUTHORSHIP_NAME_META_KEY: INJECTED_NOTICE_NAME });
        assert_eq!(persisted_user_row_name("system", Some(&meta)), None);
    }
}
