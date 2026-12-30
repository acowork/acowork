//! Answering an addressing card (ADR-106 D6) — the **rule**, once.
//!
//! A `session_choice` / `confirm_continue` card asks "which task did you mean?"
//! about a message the human already wrote. Answering it is therefore not a new
//! utterance: it is the *same words*, now addressed, re-delivered under the
//! original row's `message_id` so the transcript keeps one message instead of
//! narrating one decision twice.
//!
//! That rule used to live in both frontends (`buildCardAnswer` in desktop and
//! mobile), which meant two copies of it and one shared defect: to rebuild the
//! utterance a surface needs the original row's text, attachments and pinned
//! `@session` material, and it looked them up **in the loaded window**. A card
//! whose message had since scrolled out of the window rendered enabled buttons
//! that did nothing when clicked — measured: `if (!answer) return;`, silently.
//! That is the same class of failure design 31 removed elsewhere (a surface
//! holding a fact it cannot see), so the resolution moved here: the service owns
//! the log, the surface owns the click.
//!
//! What this module returns is the **command**, not a new fact: the text, the
//! attachments, the re-delivery key and the reference material of the original
//! utterance. The address (which session, or new work) stays with the surface,
//! because that is what the human just chose — and the two surfaces spell it
//! differently (a group answer names a session per agent).

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use crate::chat_sessions::{
    IntentMeta, KIND_SYSTEM_NOTICE, KIND_USER_MESSAGE, Participant, SessionMessage, answering_rows,
    append_message, message_by_id,
};
use crate::chat_view::question_answered;
use acowork_core::intent::chat_kinds;

/// How long a routing card stays answerable once written (ADR-137 D7).
pub const ROUTE_SUGGESTION_TTL_SECS: u64 = chat_kinds::ROUTE_SUGGESTION_TTL_SECS;

/// Everything a surface needs to re-deliver the human's own words, addressed.
///
/// Coordinates and content only — no address, no "which option": those are the
/// click, and the click is the human's fact, not the service's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CardAnswer {
    /// The agent that asked (the card's author). A card is that agent's
    /// question about its own runs, so the answer may name no other. On a
    /// routing card this is the platform, and [`Self::target_agent_id`] is set.
    pub agent_id: String,
    /// ADR-137 D7: on a routing card, the agent the card proposes. The address
    /// of the re-delivery comes from here — the card's `from` is the platform,
    /// not an asking agent. `None` on every addressing card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_agent_id: Option<String>,
    /// The original row's id, sent as `message_id` on the re-delivery: it is
    /// what keeps the transcript at one row while the delivery goes out.
    pub message_id: String,
    /// The human's own words, verbatim.
    pub text: String,
    /// The attachments the original message carried, so a re-delivery cannot
    /// quietly drop the files the human attached.
    pub attachment_ids: Vec<String>,
    /// The original row's `@session` material, filtered to the answering agent
    /// and echoed back pre-pinned (`round_id` / `terminal` included): it was
    /// decided when the row was written and must not be re-decided here.
    pub refs: Vec<serde_json::Value>,
}

/// Why a card cannot be answered.
///
/// Every variant is a caller-visible fact with its own status code: answering a
/// card is a re-delivery, so a card that cannot be answered honestly must say
/// which of the reasons applies rather than fall back to a paraphrase.
#[derive(Debug, Clone, PartialEq)]
pub enum AnswerError {
    /// No such session (or the caller is not in it).
    NotParticipant,
    /// The named row is not an addressing card.
    NotACard,
    /// The row the card asks about is not readable — the card is a dangling
    /// question; nothing can be re-delivered.
    OriginGone,
    /// A round already answers the message this card asked about, so the
    /// question was answered (by this click or another): re-delivering again
    /// would send the same words twice.
    AlreadyAnswered,
    /// ADR-137 D7: the routing card's TTL has run out. The same class as
    /// `AlreadyAnswered` — the card was real and is simply spent.
    Expired,
    /// ADR-137 D7: the routing card was closed with "don't". Spent likewise.
    Closed,
    /// ADR-137 D7: the agent a routing card proposed is no longer a live agent
    /// member, so the words cannot be delivered to it.
    TargetUnavailable,
}

impl AnswerError {
    /// The stable reason code the surface can branch on (localised there).
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotParticipant => "not_a_participant",
            Self::NotACard => "not_a_card",
            Self::OriginGone => "origin_gone",
            Self::AlreadyAnswered => "already_answered",
            Self::Expired => "expired",
            Self::Closed => "closed",
            Self::TargetUnavailable => "target_unavailable",
        }
    }
}

/// Is this row a routing card (ADR-137 D6)?
pub fn is_route_card(row: &SessionMessage) -> bool {
    row.kind == KIND_SYSTEM_NOTICE && row.meta.notice_type.as_str() == chat_kinds::ROUTE_SUGGESTION
}

/// The agent a routing card proposes, read from its single option.
pub fn route_card_target(row: &SessionMessage) -> Option<&str> {
    row.meta
        .options
        .first()
        .and_then(|o| o.get("agent_instance_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

/// Seconds until a routing card stops being answerable, or `None` for any other
/// card. Saturating: an expired card reports `Some(0)`, never a wrap-around.
pub fn route_card_expires_in(row: &SessionMessage, now: u64) -> Option<u64> {
    if !is_route_card(row) {
        return None;
    }
    let written = u64::try_from(row.ts).unwrap_or(0);
    Some((written + ROUTE_SUGGESTION_TTL_SECS).saturating_sub(now))
}

/// Why a routing card is — or is not — still an open question (ADR-137 D7).
/// One rule, two readers: the read model's `answerable` and the answer
/// entry's refusal both come from [`route_card_state`], so a surface and the
/// service can never disagree about whether a card may be clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteCardState {
    /// Still a question: the proposed agent is a typed agent member, nobody
    /// has closed it, the message it asks about has no round answering it
    /// (the card is spent the moment the human's words reached a bot — whether
    /// through this card or through a plain @), and the TTL has not run out.
    Open,
    /// A `route_suggestion_closed` row exists for this card.
    Closed,
    /// The TTL has run out.
    Expired,
    /// The proposed agent is no longer a typed agent member.
    TargetGone,
    /// The message the card asks about already has an answering round.
    Answered,
}

impl RouteCardState {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }
}

/// The state of a routing card, or `None` for every other row (the caller
/// keeps its own rule there).
pub fn route_card_state(
    row: &SessionMessage,
    answers: &HashMap<String, Vec<SessionMessage>>,
    participants: &[Participant],
    now: u64,
) -> Option<RouteCardState> {
    if !is_route_card(row) {
        return None;
    }
    let subject = row.meta.in_reply_to.trim();
    let subject_answered = !subject.is_empty()
        && answers
            .get(subject)
            .is_some_and(|rows| crate::chat_view::question_answered(rows));
    if subject_answered {
        return Some(RouteCardState::Answered);
    }
    let closed = answers
        .get(row.meta.message_id.as_str())
        .is_some_and(|rows| {
            rows.iter()
                .any(|r| r.meta.notice_type.as_str() == chat_kinds::ROUTE_SUGGESTION_CLOSED)
        });
    if closed {
        return Some(RouteCardState::Closed);
    }
    let target_live = route_card_target(row).is_some_and(|t| {
        participants.iter().any(|p| {
            p.id == t && p.identity == Some(crate::chat_sessions::ParticipantIdentity::Agent)
        })
    });
    if !target_live {
        return Some(RouteCardState::TargetGone);
    }
    Some(if route_card_expires_in(row, now).unwrap_or(0) > 0 {
        RouteCardState::Open
    } else {
        RouteCardState::Expired
    })
}

/// Whether a routing card is still an open question: `Some` for a routing card,
/// `None` for every other row (the caller keeps its own rule there).
pub fn route_card_open(
    row: &SessionMessage,
    answers: &HashMap<String, Vec<SessionMessage>>,
    participants: &[Participant],
    now: u64,
) -> Option<bool> {
    route_card_state(row, answers, participants, now).map(|state| state.is_open())
}

/// Resolve what answering `card_message_id` would send.
///
/// `who` is the human asking to answer. ADR-106 D10: only the person the card
/// asked may decide where their words go, so a bystander is refused here rather
/// than by a surface hiding buttons (an empty `to` is local mode / a broadcast
/// card, where there is exactly one human and the question is theirs).
///
/// ADR-137 D7: on a routing card the address is the card's option, and the
/// card must still be open — the TTL and the closure row are enforced here, not
/// only by the read model, because a client holding a stale page can still click.
pub fn answer(
    data_dir: &Path,
    session_id: &str,
    who: &str,
    card_message_id: &str,
) -> Result<CardAnswer, AnswerError> {
    let session = crate::chat_sessions::load(data_dir, session_id)
        .map_err(|_| AnswerError::NotParticipant)?;
    if !session.participants.iter().any(|p| p.id == who) {
        return Err(AnswerError::NotParticipant);
    }
    let card = message_by_id(data_dir, session_id, card_message_id)
        .map_err(|_| AnswerError::NotACard)?
        .ok_or(AnswerError::NotACard)?;
    // A card is a notice of a known class; anything else has no options to
    // answer, and "answered already" would be a meaningless question for it.
    if card.kind != KIND_SYSTEM_NOTICE
        || !chat_kinds::is_card_notice(card.meta.notice_type.as_str())
    {
        return Err(AnswerError::NotACard);
    }
    if !card.to.is_empty() && card.to != who {
        return Err(AnswerError::NotParticipant);
    }
    let asked = card.meta.in_reply_to.trim();
    if asked.is_empty() {
        return Err(AnswerError::OriginGone);
    }
    let original = message_by_id(data_dir, session_id, asked)
        .map_err(|_| AnswerError::OriginGone)?
        .ok_or(AnswerError::OriginGone)?;
    if original.kind != KIND_USER_MESSAGE {
        return Err(AnswerError::OriginGone);
    }
    // The answeredness judgement is the projection's, not a second copy of it
    // (design 31 §6): a round answering that message is what settles it.
    let answering = answering_rows(data_dir, session_id, &[asked.to_string()])
        .map_err(|_| AnswerError::OriginGone)?
        .remove(asked)
        .unwrap_or_default();
    if question_answered(&answering) {
        return Err(AnswerError::AlreadyAnswered);
    }

    let agent_id = card.from.trim().to_string();
    if is_route_card(&card) {
        let now = u64::try_from(crate::auth::issuer::now_unix()).unwrap_or(0);
        let own_threads = answering_rows(data_dir, session_id, std::slice::from_ref(&card.meta.message_id))
            .map_err(|_| AnswerError::NotACard)?;
        // The same rule the read model applies, naming which way the card is
        // spent so the surface can say so.
        match route_card_state(&card, &own_threads, &session.participants, now) {
            Some(RouteCardState::Open) => {}
            Some(RouteCardState::Closed) => return Err(AnswerError::Closed),
            Some(RouteCardState::Expired) => return Err(AnswerError::Expired),
            Some(RouteCardState::Answered) => return Err(AnswerError::AlreadyAnswered),
            Some(RouteCardState::TargetGone) | None => return Err(AnswerError::TargetUnavailable),
        }
        let target = route_card_target(&card)
            .filter(|t| !t.is_empty())
            .map(str::to_string);
        let Some(target) = target else {
            return Err(AnswerError::TargetUnavailable);
        };
        return Ok(CardAnswer {
            agent_id,
            target_agent_id: Some(target.clone()),
            message_id: original.meta.message_id.clone(),
            text: original.body.clone(),
            attachment_ids: attachment_ids_of(&original),
            refs: refs_for(&original.meta, &target),
        });
    }
    if agent_id.is_empty() {
        return Err(AnswerError::NotACard);
    }
    Ok(CardAnswer {
        agent_id: agent_id.clone(),
        target_agent_id: None,
        message_id: original.meta.message_id.clone(),
        text: original.body.clone(),
        attachment_ids: attachment_ids_of(&original),
        refs: refs_for(&original.meta, &agent_id),
    })
}

/// Close a routing card with "don't" (ADR-137 D7).
///
/// This is a decision a human made in the group, so it is a row: a refresh or
/// another device must still see the question closed. The row threads to the
/// **card**, never to the human message — the message's own state is untouched.
/// Only the person the card was handed to may close it (ADR-106 D10), and
/// closing twice is idempotent.
pub fn dismiss(
    data_dir: &Path,
    session_id: &str,
    who: &str,
    card_message_id: &str,
    now: i64,
) -> Result<(), AnswerError> {
    let session = crate::chat_sessions::load(data_dir, session_id)
        .map_err(|_| AnswerError::NotParticipant)?;
    if !session.participants.iter().any(|p| p.id == who) {
        return Err(AnswerError::NotParticipant);
    }
    let card = message_by_id(data_dir, session_id, card_message_id)
        .map_err(|_| AnswerError::NotACard)?
        .ok_or(AnswerError::NotACard)?;
    if !is_route_card(&card) {
        return Err(AnswerError::NotACard);
    }
    if !card.to.is_empty() && card.to != who {
        return Err(AnswerError::NotParticipant);
    }
    let threads = answering_rows(data_dir, session_id, &[card_message_id.to_string()])
        .map_err(|_| AnswerError::NotACard)?;
    if threads.get(card_message_id).is_some_and(|rows| {
        rows.iter()
            .any(|r| r.meta.notice_type.as_str() == chat_kinds::ROUTE_SUGGESTION_CLOSED)
    }) {
        return Ok(());
    }
    append_message(
        data_dir,
        session_id,
        &SessionMessage {
            seq: 0,
            ts: 0,
            from: who.to_string(),
            kind: KIND_SYSTEM_NOTICE.to_string(),
            body: String::new(),
            to: String::new(),
            meta: IntentMeta {
                message_id: uuid::Uuid::new_v4().to_string(),
                in_reply_to: card_message_id.to_string(),
                notice_type: chat_kinds::ROUTE_SUGGESTION_CLOSED.to_string(),
                ..IntentMeta::default()
            },
            attachment_ids: Vec::new(),
            attachments: Vec::new(),
        },
        now,
    )
    .map(|_| ())
    .map_err(|_| AnswerError::NotACard)
}

/// The ids a re-delivery must carry: the resolved metadata when the row has it,
/// otherwise the raw ids (`append_message` resolves them at write time, so an
/// older row may only have the latter).
fn attachment_ids_of(original: &SessionMessage) -> Vec<String> {
    if original.attachments.is_empty() {
        original.attachment_ids.clone()
    } else {
        original.attachments.iter().map(|a| a.id.clone()).collect()
    }
}

/// The original row's reference material belonging to `agent_id`.
///
/// Only that agent's: a card is one agent's question about its own runs, so
/// echoing another agent's material back would address a bystander's session.
/// The quadruples are stored opaque (`meta.refs` is `Vec<Value>`, the pinner
/// owns the shape), so they travel verbatim rather than being re-serialised
/// through a type this service does not own.
fn refs_for(meta: &IntentMeta, agent_id: &str) -> Vec<serde_json::Value> {
    meta.refs
        .iter()
        .filter(|r| r.get("agent_instance_id").and_then(|v| v.as_str()) == Some(agent_id))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_sessions::{
        Participant, ParticipantIdentity, SessionKind, append_message, create_session,
    };

    fn temp_dir() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "acowork-cardanswer-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn session(dir: &Path) -> String {
        create_session(
            dir,
            SessionKind::UserAgent,
            &[
                Participant::new("human-1", ParticipantIdentity::Human),
                Participant::new("agent-a", ParticipantIdentity::Agent),
            ],
            "hi",
            None,
            None,
            1,
        )
        .unwrap()
        .session_id
    }

    fn human(id: &str) -> SessionMessage {
        SessionMessage {
            seq: 0,
            ts: 0,
            from: "human-1".into(),
            kind: KIND_USER_MESSAGE.into(),
            body: "整理上周的报表".into(),
            to: "agent-a".into(),
            meta: IntentMeta {
                message_id: id.into(),
                ..Default::default()
            },
            attachment_ids: Vec::new(),
            attachments: Vec::new(),
        }
    }

    fn card(id: &str, asks: &str) -> SessionMessage {
        SessionMessage {
            seq: 0,
            ts: 0,
            from: "agent-a".into(),
            kind: KIND_SYSTEM_NOTICE.into(),
            body: String::new(),
            to: "human-1".into(),
            meta: IntentMeta {
                message_id: id.into(),
                in_reply_to: asks.into(),
                notice_type: "session_choice".into(),
                options: vec![serde_json::json!({"session_id": "exec-1"})],
                allow_new_task: Some(true),
                ..Default::default()
            },
            attachment_ids: Vec::new(),
            attachments: Vec::new(),
        }
    }

    /// Write a row the way a producer of an older build did: straight into the
    /// log, behind the write entry.
    ///
    /// The write entry now refuses a card whose subject is absent (a card is a
    /// question and an unanswerable question must not become durable), but the
    /// rows such a build already wrote are still on disk — and every read of them
    /// has to stay honest rather than pretend the question is live. That is what
    /// this fixture models.
    fn append_as_history(dir: &Path, sid: &str, row: &SessionMessage) {
        use std::io::Write;
        let path = crate::chat_sessions::session_dir(dir, sid).join("messages.jsonl");
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .expect("open log");
        writeln!(f, "{}", serde_json::to_string(row).expect("serialize")).expect("append");
    }

    fn round(id: &str, asks: &str) -> SessionMessage {
        SessionMessage {
            seq: 0,
            ts: 0,
            from: "agent-a".into(),
            kind: chat_kinds::EXECUTION_ROUND.into(),
            body: String::new(),
            to: "human-1".into(),
            meta: IntentMeta {
                message_id: id.into(),
                in_reply_to: asks.into(),
                agent_instance_id: "agent-a".into(),
                agent_session_id: "exec-1".into(),
                round_id: "r1".into(),
                ..Default::default()
            },
            attachment_ids: Vec::new(),
            attachments: Vec::new(),
        }
    }

    /// The rule: an answer is the human's own words, keyed to their own row, with
    /// the files and reference material that row carried. This is what the two
    /// frontends used to rebuild — from the window, which is why a scrolled-out
    /// card could not be answered at all.
    #[test]
    fn an_answer_echoes_the_original_utterance_verbatim() {
        let dir = temp_dir();
        let sid = session(&dir);
        let mut orig = human("m-1");
        orig.meta.refs = vec![
            serde_json::json!({"agent_instance_id": "agent-a", "session_id": "exec-1", "round_id": "r9", "terminal": true}),
            serde_json::json!({"agent_instance_id": "agent-b", "session_id": "exec-2"}),
        ];
        append_message(&dir, &sid, &orig, 2).unwrap();
        append_message(&dir, &sid, &card("c-1", "m-1"), 3).unwrap();

        let answer = answer(&dir, &sid, "human-1", "c-1").unwrap();
        assert_eq!(answer.agent_id, "agent-a");
        assert_eq!(answer.message_id, "m-1", "the re-delivery keeps one row");
        assert_eq!(answer.text, "整理上周的报表");
        assert!(answer.attachment_ids.is_empty());
        // Only the asking agent's material travels, and it travels pre-pinned.
        assert_eq!(answer.refs.len(), 1, "{:?}", answer.refs);
        assert_eq!(answer.refs[0]["round_id"], "r9");
        assert_eq!(answer.refs[0]["terminal"], true);
    }

    /// The ids a re-delivery carries come from the *resolved* metadata when the
    /// row has it (the store replaces the sender's raw ids at write time), and
    /// from the raw ids otherwise — dropping the files the human attached would
    /// make a card answer a different message than the one it asks about.
    #[test]
    fn attachment_ids_come_from_metadata_then_from_the_raw_list() {
        let mut row = human("m-1");
        row.attachment_ids = vec!["raw-1".into(), "raw-2".into()];
        assert_eq!(attachment_ids_of(&row), ["raw-1", "raw-2"]);

        row.attachments = vec![
            crate::chat::Attachment { id: "resolved-1".into(), ..raw_attachment() },
            crate::chat::Attachment { id: "resolved-2".into(), ..raw_attachment() },
        ];
        assert_eq!(
            attachment_ids_of(&row),
            ["resolved-1", "resolved-2"],
            "the resolved metadata wins: it is the durable part of the row"
        );
    }

    fn raw_attachment() -> crate::chat::Attachment {
        serde_json::from_value(serde_json::json!({
            "id": "x", "filename": "a.txt", "mime": "text/plain", "size": 1
        }))
        .expect("Attachment is the on-disk metadata shape")
    }

    /// ADR-106 D10: the card asks the person who spoke. A bystander is refused
    /// here, not merely by a hidden button.
    #[test]
    fn a_bystander_may_not_answer() {
        let dir = temp_dir();
        let sid = session(&dir);
        append_message(&dir, &sid, &human("m-1"), 2).unwrap();
        append_message(&dir, &sid, &card("c-1", "m-1"), 3).unwrap();
        assert_eq!(
            answer(&dir, &sid, "agent-a", "c-1"),
            Err(AnswerError::NotParticipant)
        );
    }

    /// Once a round answers the message, the card is answered: a second click
    /// must not send the same words again.
    #[test]
    fn an_answered_card_is_refused() {
        let dir = temp_dir();
        let sid = session(&dir);
        append_message(&dir, &sid, &human("m-1"), 2).unwrap();
        append_message(&dir, &sid, &card("c-1", "m-1"), 3).unwrap();
        assert!(answer(&dir, &sid, "human-1", "c-1").is_ok());
        append_message(&dir, &sid, &round("rr-1", "m-1"), 4).unwrap();
        assert_eq!(
            answer(&dir, &sid, "human-1", "c-1"),
            Err(AnswerError::AlreadyAnswered)
        );
    }

    /// A card whose message is gone is a dangling question, and the failure is
    /// named instead of silently clicking into nothing.
    #[test]
    fn a_card_without_its_message_says_so() {
        let dir = temp_dir();
        let sid = session(&dir);
        // The write entry refuses to create one...
        let err = append_message(&dir, &sid, &card("c-1", "m-ghost"), 2).unwrap_err();
        assert!(err.contains("in_reply_to"), "{err}");
        // ...but a row an older build wrote is still on disk, and the answer
        // still names why it cannot be given.
        append_as_history(&dir, &sid, &card("c-1", "m-ghost"));
        assert_eq!(
            answer(&dir, &sid, "human-1", "c-1"),
            Err(AnswerError::OriginGone)
        );
        // Not a card at all (a plain notice) has nothing to answer. Written as
        // history too: `delivery_failed` is a threaded notice, and the store
        // refuses a coordinate that resolves to nothing (ADR-106 D15).
        let mut notice = card("c-2", "m-ghost");
        notice.meta.notice_type = "delivery_failed".into();
        notice.meta.options.clear();
        append_as_history(&dir, &sid, &notice);
        assert_eq!(
            answer(&dir, &sid, "human-1", "c-2"),
            Err(AnswerError::NotACard)
        );
    }

    fn route_card(id: &str, asks: &str, target: &str, ts: i64) -> SessionMessage {
        let mut row = card(id, asks);
        row.from = "system".into();
        row.ts = ts;
        row.meta = IntentMeta {
            message_id: id.into(),
            in_reply_to: asks.into(),
            notice_type: "route_suggestion".into(),
            options: vec![serde_json::json!({"agent_instance_id": target, "label": "A"})],
            allow_new_task: Some(false),
            why: Some("看起来是给 agent-a 的".into()),
            ..Default::default()
        };
        row
    }

    fn group(dir: &Path) -> String {
        create_session(
            dir,
            SessionKind::UserGroup,
            &[
                Participant::new("human-1", ParticipantIdentity::Human),
                Participant::new("agent-a", ParticipantIdentity::Agent),
                Participant::new("agent-b", ParticipantIdentity::Agent),
            ],
            "g",
            None,
            None,
            1,
        )
        .unwrap()
        .session_id
    }

    /// ADR-137 D7: answering a routing card re-delivers the human's words to
    /// the agent the card proposes — the option is the address, `from` is the
    /// platform and addresses nothing.
    #[test]
    fn a_route_card_answers_to_its_option() {
        let dir = temp_dir();
        let sid = group(&dir);
        let now = crate::auth::issuer::now_unix();
        append_message(&dir, &sid, &human("m-1"), now).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:m-1", "m-1", "agent-b", now),
            now,
        )
        .unwrap();
        let answer = answer(&dir, &sid, "human-1", "route:m-1").unwrap();
        assert_eq!(answer.agent_id, "system");
        assert_eq!(answer.target_agent_id.as_deref(), Some("agent-b"));
        assert_eq!(answer.message_id, "m-1");
        assert_eq!(answer.text, "整理上周的报表");
    }

    /// A routing card is spent when its TTL runs out, when it is closed, or
    /// when the agent it proposed has left — and the refusal names which.
    #[test]
    fn a_route_card_expires_closes_and_goes_stale() {
        let dir = temp_dir();
        let sid = group(&dir);
        let now = crate::auth::issuer::now_unix();
        append_message(&dir, &sid, &human("m-1"), now).unwrap();
        let stale = crate::auth::issuer::now_unix() - ROUTE_SUGGESTION_TTL_SECS as i64 - 1;
        append_message(&dir, &sid, &human("m-2"), 101).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:old", "m-2", "agent-a", stale),
            stale,
        )
        .unwrap();
        assert_eq!(
            answer(&dir, &sid, "human-1", "route:old").unwrap_err(),
            AnswerError::Expired
        );

        append_message(&dir, &sid, &human("m-3"), 102).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:m-3", "m-3", "agent-a", 120),
            121,
        )
        .unwrap();
        dismiss(&dir, &sid, "human-1", "route:m-3", now).unwrap();
        assert_eq!(
            answer(&dir, &sid, "human-1", "route:m-3").unwrap_err(),
            AnswerError::Closed
        );

        append_message(&dir, &sid, &human("m-4"), 103).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:m-4", "m-4", "ghost", now),
            now,
        )
        .unwrap();
        assert_eq!(
            answer(&dir, &sid, "human-1", "route:m-4").unwrap_err(),
            AnswerError::TargetUnavailable
        );

        // A card is spent the moment its message reached a bot — through this
        // card or through a plain @ — so an answered message closes its card
        // without a closure row.
        append_message(&dir, &sid, &human("m-5"), 104).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:m-5", "m-5", "agent-a", now),
            now,
        )
        .unwrap();
        let (rows, _) = crate::chat_sessions::read_messages(&dir, &sid, 0, 50).unwrap();
        let open = |answers: &HashMap<String, Vec<SessionMessage>>| {
            route_card_open(
                rows.iter().find(|r| r.meta.message_id == "route:m-5").unwrap(),
                answers,
                &[Participant::new("agent-a", crate::chat_sessions::ParticipantIdentity::Agent)],
                u64::try_from(now).unwrap_or(0),
            )
        };
        let answers = crate::chat_sessions::answering_rows(&dir, &sid, &["m-5".to_string()]).unwrap();
        assert_eq!(open(&answers), Some(true), "a round-less message keeps the card open");
        append_message(&dir, &sid, &round("r-5", "m-5"), now).unwrap();
        let answers = crate::chat_sessions::answering_rows(&dir, &sid, &["m-5".to_string()]).unwrap();
        assert_eq!(open(&answers), Some(false), "an answered message closes its card");
        assert_eq!(
            answer(&dir, &sid, "human-1", "route:m-5").unwrap_err(),
            AnswerError::AlreadyAnswered
        );
    }

    /// Only the person the card was handed to may close it; closing twice
    /// writes one row, and the closure threads to the card, not the message.
    #[test]
    fn closing_a_route_card_is_the_addressees_decision_and_is_idempotent() {
        let dir = temp_dir();
        let sid = group(&dir);
        let now = crate::auth::issuer::now_unix();
        append_message(&dir, &sid, &human("m-1"), now).unwrap();
        append_message(
            &dir,
            &sid,
            &route_card("route:m-1", "m-1", "agent-a", now),
            now,
        )
        .unwrap();
        let now = crate::auth::issuer::now_unix();
        assert_eq!(
            dismiss(&dir, &sid, "agent-a", "route:m-1", now).unwrap_err(),
            AnswerError::NotParticipant
        );
        assert_eq!(
            dismiss(&dir, &sid, "human-1", "m-1", now).unwrap_err(),
            AnswerError::NotACard
        );
        dismiss(&dir, &sid, "human-1", "route:m-1", now).unwrap();
        dismiss(&dir, &sid, "human-1", "route:m-1", now).unwrap();
        let threads = answering_rows(&dir, &sid, &["route:m-1".to_string()]).unwrap();
        let rows = threads
            .get("route:m-1")
            .expect("the closure threads to the card");
        assert_eq!(rows.len(), 1, "closing twice writes one row");
        assert_eq!(rows[0].meta.notice_type, "route_suggestion_closed");
        assert_eq!(rows[0].from, "human-1");
        // The human message's own thread is untouched: only the card points at it.
        let own = answering_rows(&dir, &sid, &["m-1".to_string()]).unwrap();
        assert!(
            own["m-1"]
                .iter()
                .all(|r| r.meta.notice_type == "route_suggestion")
        );
    }

    /// The platform's name opens the write entry for the two routing notices
    /// only: any other row under `from: "system"` is still refused, because a
    /// sender nobody can hold accountable must not be able to write the log.
    #[test]
    fn the_platform_sender_is_admitted_for_routing_notices_only() {
        let dir = temp_dir();
        let sid = group(&dir);
        let now = crate::auth::issuer::now_unix();
        let mut stranger = route_card("route:x", "none", "agent-a", now);
        stranger.meta.notice_type = "budget_exhausted".into();
        stranger.meta.in_reply_to = String::new();
        let err = append_message(&dir, &sid, &stranger, now).unwrap_err();
        assert!(err.contains("not a participant"), "{err}");
    }
}
