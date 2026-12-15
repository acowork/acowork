//! Read-side views over history by **authorship** — the middleware between the
//! data model ([`acowork_core::message_origin`]) and every consumer that has to
//! ask "did a human say this?".
//!
//! The bug this exists for: a summary came out of a compaction carrying
//! `[shell job finished] job_id=…` notices, because the old fallback path
//! joined *every* `User`-role row and the runtime writes its notices as `User`
//! to get past providers that reject non-first `System` messages. The
//! compaction transcript's role labels and the level-5 retention plan ("keep
//! the current user message") ask the same question, and each answered it
//! differently.
//!
//! So the question is answered once, here, and consumers never inspect `name`.

use acowork_core::message_origin::MessageOrigin;
use acowork_core::providers::traits::ChatMessage;

/// The newest user-authored message, index and all.
///
/// Used wherever "the current user message" has to survive compaction — a
/// freshly injected shell notice is the newest `User` row at that moment and
/// must not be mistaken for the turn the human is waiting on.
pub(crate) fn last_user_authored_index(messages: &[ChatMessage]) -> Option<usize> {
    messages.iter().rposition(ChatMessage::is_user_authored)
}

/// The label the compaction/distillation transcript shows for a message.
///
/// `[InjectedNotice]` is deliberately distinct from `[User]`: the compact model
/// is told to list every user intent verbatim, so a runtime notice wearing the
/// user label ends up quoted back as intent. Naming it for what it is lets the
/// model summarise it as machinery instead.
pub(crate) fn transcript_label(msg: &ChatMessage) -> String {
    match msg.origin() {
        MessageOrigin::CompactionMarker => "CompactionSummary".to_string(),
        MessageOrigin::InjectedNotice => "InjectedNotice".to_string(),
        MessageOrigin::System => "System".to_string(),
        MessageOrigin::UserAuthored => "User".to_string(),
        MessageOrigin::Assistant => "Assistant".to_string(),
        MessageOrigin::Tool => match msg.name.as_deref() {
            Some(name) => {
                let tc_id = msg.tool_call_id.as_deref().unwrap_or("?");
                format!("Tool(name={name}, id={tc_id})")
            }
            None => "Tool".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(text: &str) -> ChatMessage {
        let mut m = ChatMessage::user(text);
        m.name = Some(acowork_core::message_origin::INJECTED_NOTICE_NAME.to_string());
        m
    }

    fn marker() -> ChatMessage {
        let mut m = ChatMessage::user("<summary>old</summary>");
        m.name = Some(acowork_core::message_origin::COMPACTION_SUMMARY_NAME.to_string());
        m
    }

    #[test]
    fn the_newest_user_row_can_be_a_notice_and_is_skipped() {
        let history = vec![
            ChatMessage::user("the real turn"),
            notice("[shell job finished] job_id=sh-1"),
        ];
        assert_eq!(last_user_authored_index(&history), Some(0));
    }

    #[test]
    fn labels_separate_notices_from_user_speech() {
        assert_eq!(transcript_label(&ChatMessage::user("hi")), "User");
        assert_eq!(transcript_label(&notice("job")), "InjectedNotice");
        assert_eq!(transcript_label(&marker()), "CompactionSummary");
        assert_eq!(
            transcript_label(&ChatMessage {
                role: acowork_core::providers::traits::MessageRole::System,
                content: "prompt".into(),
                ..Default::default()
            }),
            "System"
        );
        let mut tool = ChatMessage::tool("toolu_9", "out");
        tool.name = Some("bash".to_string());
        assert_eq!(transcript_label(&tool), "Tool(name=bash, id=toolu_9)");
    }
}