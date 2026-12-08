//! Where may an archive cut? (data model)
//!
//! The cut is not the model's decision and not a token watermark: it is the
//! most recent **round boundary minus one round**, and it always lands on a
//! `user` row. Two things must survive every archive, verbatim:
//!
//! - the last complete round trip (the user's words plus the full response),
//! - the round currently in flight, tool results included.
//!
//! Getting this wrong is how a session loses "what we are doing right now"
//! (design §11 risk 11), so the rule lives here as a pure function over the
//! entry list and is unit-tested in isolation.

use crate::conversation::ConversationEntry;

/// A cut that is safe to take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boundary {
    /// First entry that goes into the branch.
    pub span_start: usize,
    /// One past the last entry that goes into the branch.
    pub span_end: usize,
}

impl Boundary {
    /// Number of entries the branch would take.
    pub fn len(&self) -> usize {
        self.span_end - self.span_start
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A `user` row a human wrote.
///
/// Runtime notices also wear the `user` role (they exist to wake the model) and
/// markers/digests wear it too; neither is a person speaking, and neither may
/// count as a round start — otherwise "keep the last round" would measure
/// against a notice the runtime injected.
pub(crate) fn is_human_user(entry: &ConversationEntry) -> bool {
    entry.role == "user"
        && entry.kind.is_none()
        && acowork_core::message_origin::persisted_user_row_name(
            &entry.role,
            entry.metadata.as_ref(),
        )
        .is_none()
}

/// Rows that are derived context rather than conversation: the branch-index
/// projection itself. It is re-rendered from `index.jsonl` after every archive,
/// so archiving a copy of it would only duplicate the catalog inside a branch.
pub fn is_projection(entry: &ConversationEntry) -> bool {
    entry.kind.as_deref() == Some(crate::conversation::ENTRY_KIND_BRANCH_INDEX)
}

/// The cut to take, or `None` when this session must not archive yet.
///
/// `None` means "nothing older than the tail exists": fewer than two human
/// rounds after the leading system rows. A single-turn session has no history
/// to put in a branch, and a boundary that took the only round would archive
/// the live context.
pub fn archive_boundary(entries: &[ConversationEntry]) -> Option<Boundary> {
    // Leading `system` rows are identity / workspace context, not a segment.
    // A segment always starts at a user row (design §2.6 rule 3).
    let span_start = entries.iter().position(is_human_user)?;

    let round_starts: Vec<usize> = entries
        .iter()
        .enumerate()
        .skip(span_start)
        .filter(|(_, e)| is_human_user(e))
        .map(|(i, _)| i)
        .collect();

    // Keep the last two rounds: the newest complete round trip plus whatever is
    // in flight. One round would satisfy "≥1 complete roundtrip" only by luck.
    if round_starts.len() < 3 {
        return None;
    }
    let span_end = round_starts[round_starts.len() - 2];
    (span_end > span_start).then_some(Boundary {
        span_start,
        span_end,
    })
}

/// The rows a branch takes, and the rows the trunk keeps.
///
/// The projection row (if the trunk already has one) is dropped from both sides:
/// it is regenerated on every archive, so it belongs to neither.
pub fn split(entries: &[ConversationEntry]) -> Option<(Vec<ConversationEntry>, Vec<ConversationEntry>)> {
    let boundary = archive_boundary(entries)?;
    let span: Vec<ConversationEntry> = entries[boundary.span_start..boundary.span_end]
        .iter()
        .filter(|e| !is_projection(e))
        .cloned()
        .collect();
    if span.is_empty() {
        return None;
    }
    let leading: Vec<ConversationEntry> = entries[..boundary.span_start]
        .iter()
        .filter(|e| !is_projection(e))
        .cloned()
        .collect();
    let mut trunk = leading;
    trunk.extend(
        entries[boundary.span_end..]
            .iter()
            .filter(|e| !is_projection(e))
            .cloned(),
    );
    Some((span, trunk))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> ConversationEntry {
        ConversationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: "2026-01-01T00:00:00.000Z".into(),
            role: "user".into(),
            content: text.into(),
            metadata: None,
            kind: None,
        }
    }

    fn assistant(text: &str) -> ConversationEntry {
        ConversationEntry {
            role: "assistant".into(),
            ..user(text)
        }
    }

    fn tool(text: &str) -> ConversationEntry {
        ConversationEntry {
            role: "tool_result".into(),
            ..user(text)
        }
    }

    fn notice(text: &str) -> ConversationEntry {
        ConversationEntry {
            metadata: Some(serde_json::json!({
                acowork_core::message_origin::AUTHORSHIP_NAME_META_KEY:
                    acowork_core::message_origin::INJECTED_NOTICE_NAME
            })),
            ..user(text)
        }
    }

    fn system(text: &str) -> ConversationEntry {
        ConversationEntry {
            role: "system".into(),
            ..user(text)
        }
    }

    /// Three round trips: q1/a1, q2/a2, q3/a3.
    fn three_rounds() -> Vec<ConversationEntry> {
        vec![
            system("identity"),
            user("q1"),
            assistant("a1"),
            user("q2"),
            assistant("a2"),
            user("q3"),
            assistant("a3"),
        ]
    }

    #[test]
    fn the_last_round_trip_and_the_live_round_stay_in_the_trunk() {
        let entries = three_rounds();
        let (span, trunk) = split(&entries).expect("three rounds are archivable");
        assert_eq!(span.len(), 2, "q1 + a1 go to the branch");
        assert_eq!(span[0].content, "q1");
        assert_eq!(
            trunk.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
            vec!["identity", "q2", "a2", "q3", "a3"],
            "leading system rows stay; the last two rounds stay verbatim"
        );
    }

    #[test]
    fn a_single_turn_session_never_archives() {
        let entries = vec![system("identity"), user("q1"), assistant("a1")];
        assert!(archive_boundary(&entries).is_none());
        assert!(split(&entries).is_none());
    }

    #[test]
    fn two_rounds_are_not_enough() {
        let entries = vec![user("q1"), assistant("a1"), user("q2"), assistant("a2")];
        assert!(archive_boundary(&entries).is_none());
    }

    #[test]
    fn an_unfinished_tool_loop_is_never_cut() {
        let mut entries = three_rounds();
        entries.push(user("q4"));
        entries.push(assistant(""));
        entries.push(tool("tool output"));
        let (_span, trunk) = split(&entries).expect("archivable");
        assert_eq!(
            trunk.iter().map(|e| e.content.as_str()).collect::<Vec<_>>(),
            vec!["identity", "q3", "a3", "q4", "", "tool output"],
            "the newest complete round trip and the in-flight round stay intact"
        );
    }

    #[test]
    fn an_injected_notice_is_not_a_round_start() {
        let mut entries = three_rounds();
        // A shell/subagent completion notice landing between rounds must not
        // be treated as "the user said something" — it would shift the cut by
        // one round.
        let n = notice("[subagent finished] job_id=J-00001");
        entries.insert(4, n);
        let b = archive_boundary(&entries).unwrap();
        assert_eq!(entries[b.span_end].content, "q2");
    }

    #[test]
    fn an_existing_projection_is_dropped_from_both_sides() {
        let mut entries = three_rounds();
        let mut projection = system("B-00001 · something");
        projection.kind = Some(crate::conversation::ENTRY_KIND_BRANCH_INDEX.to_string());
        entries.insert(1, projection);
        let (span, trunk) = split(&entries).unwrap();
        assert_eq!(span.len(), 2);
        assert!(
            !trunk
                .iter()
                .any(|e| e.kind.as_deref() == Some(crate::conversation::ENTRY_KIND_BRANCH_INDEX)),
            "the projection is re-rendered, never archived or kept stale"
        );
    }
}