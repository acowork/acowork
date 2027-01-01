//! What a landed row owes the topic (ADR-138 §5.1 / §5.2 / §5.3).
//!
//! Two jobs, in this order and no other: **stamp** the facts the Gateway owns
//! onto the row before it is written (`mentions`, `panel_root`, `panel_close`),
//! then **plan** the deliveries the transcript now implies. Nothing is
//! remembered between the two — a missed wake heals on the next row written
//! (ADR-138 D2), and a failed decision never rolls back a row that landed.
//!
//! The deliveries are returned, not sent: the adapter owns the transport, this
//! layer owns the decision.

use acowork_core::intent::chat_kinds;

use crate::middleware::domain::group_panel::context;
use crate::middleware::domain::group_panel::kernel::{
    self, Answer, PanelRow, PanelState, RosterEntry, Wake,
};
use crate::middleware::domain::intent::chat_client::SessionInfo;
use crate::middleware::domain::intent::delivery::DeliveryRequest;
use crate::middleware::domain::intent::policy::chat_grant;
use crate::startup::state::SharedState;

/// One body is capped at this many characters before it rides a delivery: a
/// topic's rounds are paid for out of the same context budget as any other turn.
const BODY_MAX_CHARS: usize = 2000;

fn cap(s: &str) -> String {
    s.chars().take(BODY_MAX_CHARS).collect()
}

/// What the topic learned from the row that just landed.
#[derive(Debug, Clone)]
pub struct TopicStamp {
    /// The row as the kernel folds it — stamped meta included.
    pub row: PanelRow,
    /// The topic with that row in it.
    pub state: PanelState,
    /// The topic's roster, host first, as read once while stamping — the
    /// labels the wake planner draws, so it does not read the group again.
    pub roster: Vec<RosterEntry>,
}

fn put_meta(meta: &mut serde_json::Value, key: &str, value: serde_json::Value) {
    if let Some(map) = meta.as_object_mut() {
        map.insert(key.to_string(), value);
    }
}

/// The topic roster as the Runtime's prompt block wants it: `{id, label}` per
/// entry. Shared by the wake planner and the fan-out's opening delivery.
pub fn roster_json(roster: &[RosterEntry]) -> serde_json::Value {
    serde_json::Value::Array(
        roster
            .iter()
            .map(|e| serde_json::json!({ "id": e.id, "label": e.label }))
            .collect(),
    )
}

fn label_of<'a>(roster: &'a [RosterEntry], id: &'a str) -> &'a str {
    roster
        .iter()
        .find(|e| e.id == id)
        .map(|e| e.label.as_str())
        .unwrap_or(id)
}

/// The topic an incoming row belongs to.
///
/// A row's coordinate in the topic is the row it answers: the root names
/// itself, and every later row names the topic through its parent. A parent
/// with no `panel_root` is not part of any topic — the row is an ordinary
/// answer and this returns `None` (ADR-138 D6: off, or out of a topic, the
/// behaviour is the one ACwWork has always had).
fn topic_of(rows: &[PanelRow], in_reply_to: &str) -> Option<String> {
    if in_reply_to.is_empty() {
        return None;
    }
    let parent = rows.iter().find(|r| r.message_id == in_reply_to)?;
    (!parent.panel_root.is_empty()).then(|| parent.panel_root.clone())
}

/// What the Gateway stamps onto an incoming `agent_message`, decided from the
/// topic's rows alone — no I/O, so the whole decision is testable on values.
///
/// `None` = this row is not part of a topic (or the topic cannot be opened),
/// and the caller must write it exactly as it arrived. Every role question is
/// answered by the transcript, never by the row: a row that claims to be the
/// host of a topic it is not part of is just an agent message.
pub struct StampFacts {
    pub root: String,
    /// ADR-138 D9: copied from the root row onto every later row.
    pub topic_no: u32,
    /// `meta.mentions` to stamp: the host's hits, nothing for a participant.
    pub mentions: Vec<String>,
    /// `meta.panel_close` to stamp: the host's answer to a close request.
    pub panel_close: bool,
    /// `@` names outside the topic's roster — audit only (ADR-138 D5).
    pub off_list: Vec<String>,
    /// `@` names a participant used — inert, audit only.
    pub out_of_bounds: Vec<String>,
    pub landed: PanelRow,
    pub state: PanelState,
}

/// Why [`stamp_facts`] returned `None`: the caller logs the two evictions
/// differently (a parent that aged out of the log is routine, a topic whose
/// root is gone is not).
#[derive(Debug, PartialEq, Eq)]
pub enum NotInTopic {
    /// The row answers something that is no topic row at all — the common case.
    Ordinary,
    /// The parent is a topic row but the root could not be read.
    RootMissing,
    /// Neither host nor participant of the topic.
    Bystander,
}

pub fn stamp_facts(
    rows: &[PanelRow],
    in_reply_to: &str,
    from: &str,
    body: &str,
    roster: &[RosterEntry],
    message_id: &str,
) -> Result<StampFacts, NotInTopic> {
    let root = topic_of(rows, in_reply_to).ok_or(NotInTopic::Ordinary)?;
    let before = kernel::derive(rows, &root);
    if !before.opened {
        return Err(NotInTopic::RootMissing);
    }
    let is_host = from == before.host;
    let is_participant = before.participants.iter().any(|p| p == from);
    if !is_host && !is_participant {
        return Err(NotInTopic::Bystander);
    }

    // ADR-138 D8: host wakes come from the protected `topic` tool, not from
    // prose `@`. Still scan the body so an out-of-bounds `@` is visible in
    // the log; host `mentions` stay empty here and are written by
    // `POST /api/intents/topic` (invite) onto the host row.
    let scan = kernel::parse_mentions(body, roster);
    let (mentions, out_of_bounds) = if is_host {
        (Vec::new(), Vec::new())
    } else {
        (Vec::new(), scan.hits)
    };
    // A conclusion is owed exactly once per close request (ADR-138 D3): the
    // request is the initiator's, the stamp is the Gateway's.
    let panel_close = is_host && before.close_requested;

    let topic_no = before.topic_no;
    let landed = PanelRow {
        message_id: message_id.to_string(),
        kind: chat_kinds::AGENT_MESSAGE.to_string(),
        from: from.to_string(),
        body: body.to_string(),
        mentions: mentions.clone(),
        panel_root: root.clone(),
        topic_no,
        panel_close,
        in_reply_to: in_reply_to.to_string(),
    };
    let mut all = rows.to_vec();
    all.push(landed.clone());
    Ok(StampFacts {
        root: root.clone(),
        topic_no,
        mentions,
        panel_close,
        off_list: scan.off_list,
        out_of_bounds,
        landed,
        state: kernel::derive(&all, &root),
    })
}

/// Stamp the topic's facts onto an incoming `agent_message`, before it lands.
///
/// `None` = this row is not part of a topic (or the topic cannot be read), and
/// the caller must write it exactly as it arrived.
pub async fn stamp_agent_row(
    shared: &SharedState,
    port: u16,
    session: &SessionInfo,
    enforce_permissions: bool,
    meta: &mut serde_json::Value,
    from: &str,
    body: &str,
) -> Option<TopicStamp> {
    let in_reply_to = meta
        .get("in_reply_to")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let message_id = meta
        .get("message_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // The topic is read by paging back from the newest row until the row this
    // answers and the topic's root are both in hand (ADR-096 stays bounded:
    // at most `MAX_TOPIC_PAGES`). A topic older than that is the one case the
    // transcript cannot heal from — logged as a warning below.
    let rows = match context::topic_rows(port, &session.session_id, from, &in_reply_to).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(
                chat_session_id = %session.session_id,
                error = %e,
                "panel: the topic's rows could not be read — the row lands unstamped"
            );
            return None;
        }
    };
    // The roster the body is scanned against is the topic's own participants,
    // so the root is resolved first — the same lookup `stamp_facts` makes.
    // Read once with the host as author, host first; the wake planner reuses it.
    let root = topic_of(&rows, &in_reply_to)?;
    let before = kernel::derive(&rows, &root);
    let mut ids = vec![before.host.clone()];
    ids.extend(before.participants.iter().cloned());
    let all = context::roster(shared, session, enforce_permissions, &before.host, &ids).await;
    let scan_roster: Vec<RosterEntry> = all
        .iter()
        .filter(|e| e.id != before.host)
        .cloned()
        .collect();
    let facts = match stamp_facts(
        &rows,
        &in_reply_to,
        from,
        body,
        &scan_roster,
        &message_id,
    ) {
        Ok(facts) => facts,
        Err(NotInTopic::Ordinary) | Err(NotInTopic::Bystander) => return None,
        Err(NotInTopic::RootMissing) => {
            tracing::warn!(
                chat_session_id = %session.session_id,
                in_reply_to = %in_reply_to,
                "panel: the topic's root row is outside the readable log — the row lands unstamped"
            );
            return None;
        }
    };
    if !facts.off_list.is_empty() {
        tracing::info!(
            chat_session_id = %session.session_id,
            topic = %facts.root,
            from = %from,
            off_list = ?facts.off_list,
            "panel: @ named somebody outside the topic's roster — not delivered"
        );
    }
    if !facts.out_of_bounds.is_empty() {
        tracing::info!(
            chat_session_id = %session.session_id,
            topic = %facts.root,
            from = %from,
            out_of_bounds = ?facts.out_of_bounds,
            "panel: a participant named somebody — no delivery"
        );
    }

    put_meta(
        meta,
        "panel_root",
        serde_json::Value::String(facts.root.clone()),
    );
    if facts.topic_no > 0 {
        put_meta(
            meta,
            "topic_no",
            serde_json::Value::Number(facts.topic_no.into()),
        );
    }
    put_meta(meta, "mentions", serde_json::json!(facts.mentions));
    if facts.panel_close {
        put_meta(meta, "panel_close", serde_json::Value::Bool(true));
    }
    Some(TopicStamp {
        row: facts.landed,
        state: facts.state,
        roster: all,
    })
}

/// ADR-138 D8: host `topic` invite — stamp invites onto `host_row` mentions
/// and build participant deliveries. Gateway is the channel; the host tool
/// chose the targets.
pub async fn invite_deliveries(
    shared: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    root: &str,
    host: &str,
    host_row: &str,
    question: &str,
    targets: &[String],
    round: u32,
    initiator: &str,
    root_body: &str,
    roster: &[RosterEntry],
    topic_no: u32,
) -> Vec<DeliveryRequest> {
    let chat_session_id = session.session_id.clone();
    let host_label = label_of(roster, host).to_string();
    let ctx = WakeCtx {
        chat_session_id: &chat_session_id,
        repo: session.repo.as_deref().unwrap_or_default(),
        rounds_hint: session.panel_rounds_hint,
        prompt: session.panel_prompt.as_deref().unwrap_or_default(),
        topic_no,
    };
    let mut out = Vec::new();
    for target in targets {
        if !context::may_deliver(shared, enforce_permissions, target, host).await {
            tracing::warn!(
                chat_session_id = %chat_session_id,
                topic = %root,
                target = %target,
                "panel topic invite: participant cannot receive from the host — skipped"
            );
            continue;
        }
        out.push(participant_delivery(
            &ctx,
            root,
            host,
            &host_label,
            initiator,
            root_body,
            round,
            host_row,
            question,
            target,
        ));
    }
    out
}

/// What the topic owes now that the row landed: nobody, one round of
/// participants, or the host with the answers it collected.
pub async fn plan_wakes(
    shared: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    topic: &TopicStamp,
) -> Vec<DeliveryRequest> {
    let st = &topic.state;
    let Some(wake) = kernel::next_wake(st, &topic.row) else {
        return Vec::new();
    };

    // One roster, read once while stamping (host first, the host as author):
    // the labels a payload draws, and the host's own name in a participant's
    // prompt.
    let all = &topic.roster;
    let participants: Vec<RosterEntry> = all
        .iter()
        .filter(|e| e.id != st.host)
        .cloned()
        .collect();
    let host = st.host.clone();
    let host_label = label_of(all, &host).to_string();
    let chat_session_id = session.session_id.clone();

    match wake {
        // ── the host named somebody: they are asked now, and only the host
        // decides who (ADR-138 D1) ──────────────────────────────────────
        Wake::Participants {
            row,
            round,
            targets,
        } => {
            let question = cap(&topic.row.body);
            let ctx = WakeCtx {
                chat_session_id: &chat_session_id,
                repo: session.repo.as_deref().unwrap_or_default(),
                rounds_hint: session.panel_rounds_hint,
                prompt: session.panel_prompt.as_deref().unwrap_or_default(),
                topic_no: st.topic_no,
            };
            let mut out = Vec::new();
            for target in targets {
                if !context::may_deliver(shared, enforce_permissions, &target, &host).await {
                    tracing::warn!(
                        chat_session_id = %chat_session_id,
                        topic = %st.root,
                        target = %target,
                        "panel: a named participant cannot receive from the host — skipped"
                    );
                    continue;
                }
                out.push(participant_delivery(
                    &ctx,
                    &st.root,
                    &host,
                    &host_label,
                    &st.initiator,
                    &cap(&st.root_body),
                    round,
                    &row,
                    &question,
                    &target,
                ));
            }
            out
        }
        // ── the round is in: the host reads it and moves the topic on ────
        Wake::Host {
            row,
            after,
            round,
            answers,
        } => {
            let ctx = WakeCtx {
                chat_session_id: &chat_session_id,
                repo: session.repo.as_deref().unwrap_or_default(),
                rounds_hint: session.panel_rounds_hint,
                prompt: session.panel_prompt.as_deref().unwrap_or_default(),
                topic_no: st.topic_no,
            };
            vec![host_delivery(
                &ctx,
                &st.root,
                &host,
                roster_json(&participants),
                round,
                // The conclusion is owed only when the initiator asked for one.
                st.close_requested,
                &st.initiator,
                &answers_message(&answers, all),
                &row,
                &after,
            )]
        }
    }
}

/// What every wake of one session shares.
struct WakeCtx<'a> {
    chat_session_id: &'a str,
    repo: &'a str,
    rounds_hint: u32,
    /// The group's own collaboration rules (ADR-138 §6.2), if any.
    prompt: &'a str,
    /// ADR-138 D9: human-facing short code (`0` = none).
    topic_no: u32,
}

/// The delivery that asks one participant the host's question.
#[allow(clippy::too_many_arguments)]
fn participant_delivery(
    ctx: &WakeCtx<'_>,
    root: &str,
    host: &str,
    host_label: &str,
    initiator: &str,
    root_body: &str,
    round: u32,
    host_row: &str,
    question: &str,
    target: &str,
) -> DeliveryRequest {
    let mut panel = serde_json::json!({
        "root": root,
        "role": "participant",
        "round": round,
        "host": { "id": host, "label": host_label },
        "initiator": initiator,
        "root_body": root_body,
    });
    if ctx.topic_no > 0 {
        panel["topic_no"] = serde_json::json!(ctx.topic_no);
    }
    DeliveryRequest {
        aware_users: Vec::new(),
        // The mailbox key names the round and the addressee: a duplicate
        // trigger merges into the same entry, and the answer's own
        // `in_reply_to` (the host row) stays a coordinate the store can
        // resolve (ADR-106 D15).
        message_id: format!("panel:{root}:p:{host_row}:{target}"),
        conversation_id: String::new(),
        // ADR-138 §5.3: the host is the initiator of a participant's turn —
        // the topic's host, in this group Chat, and nothing else.
        from_instance: host.to_string(),
        from_session_id: String::new(),
        target_instance: target.to_string(),
        action: "chat".to_string(),
        params_json: chat_params(chat_kinds::GROUP_PANEL_PARTICIPANT, question, panel),
        source_chat_session_id: ctx.chat_session_id.to_string(),
        // A participant writes its answer into the group it was named in.
        // There is no human in this thread: the host is an agent, so nothing
        // here is answerable.
        chat_grant: chat_grant(ctx.chat_session_id, true, Some(false)),
        repo: ctx.repo.to_string(),
        session_config_json: String::new(),
        // Not `request`: only a `user_message` origin reaches the chat face
        // (ADR-138 §0-10).
        kind: chat_kinds::USER_MESSAGE.to_string(),
        in_reply_to: host_row.to_string(),
        status: String::new(),
        has_human: Some(false),
        chat_attachment_ids: Vec::new(),
        chat_row_id: host_row.to_string(),
        interrupt: None,
    }
}

/// The delivery that puts a round's answers in front of the host.
#[allow(clippy::too_many_arguments)]
fn host_delivery(
    ctx: &WakeCtx<'_>,
    root: &str,
    host: &str,
    roster: serde_json::Value,
    round: u32,
    close: bool,
    initiator: &str,
    answers: &str,
    wake_row: &str,
    after: &str,
) -> DeliveryRequest {
    let mut panel = serde_json::json!({
        "root": root,
        "role": "host",
        "roster": roster,
        "round": round,
        "rounds_hint": ctx.rounds_hint,
        "prompt": ctx.prompt,
        "close": close,
    });
    if ctx.topic_no > 0 {
        panel["topic_no"] = serde_json::json!(ctx.topic_no);
    }
    DeliveryRequest {
        aware_users: Vec::new(),
        // Distinct per answer set — a re-wake is a new round, a duplicate
        // trigger the same one.
        message_id: format!("panel:{root}:wake:{after}:{wake_row}"),
        conversation_id: String::new(),
        // The human who opened the topic speaks for the round: the host's own
        // Chat is theirs, and a peer agent would need a receive permission
        // this delivery must not depend on.
        from_instance: initiator.to_string(),
        from_session_id: String::new(),
        target_instance: host.to_string(),
        action: "chat".to_string(),
        params_json: chat_params(chat_kinds::GROUP_PANEL_HOST, answers, panel),
        source_chat_session_id: ctx.chat_session_id.to_string(),
        chat_grant: chat_grant(ctx.chat_session_id, true, Some(true)),
        repo: ctx.repo.to_string(),
        session_config_json: String::new(),
        kind: chat_kinds::USER_MESSAGE.to_string(),
        in_reply_to: wake_row.to_string(),
        status: String::new(),
        has_human: Some(true),
        chat_attachment_ids: Vec::new(),
        chat_row_id: wake_row.to_string(),
        interrupt: None,
    }
}

/// The `params` payload of a panel delivery — the same four keys every chat
/// delivery carries, plus the topic's facts as data (ADR-138 §6.1).
fn chat_params(chat_kind: &str, message: &str, panel: serde_json::Value) -> String {
    serde_json::json!({
        "message": message,
        "chat_attachment_ids": [],
        "chat_attachments": [],
        "chat_kind": chat_kind,
        chat_kinds::PANEL_PARAM: panel,
    })
    .to_string()
}

/// One round's answers as one message, every speaker named so the host can
/// attribute an opinion without reading the transcript back.
fn answers_message(answers: &[Answer], roster: &[RosterEntry]) -> String {
    answers
        .iter()
        .map(|a| format!("{}：{}", label_of(roster, &a.from), cap(&a.body)))
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roster(pairs: &[(&str, &str)]) -> Vec<RosterEntry> {
        pairs
            .iter()
            .map(|(id, label)| RosterEntry {
                id: id.to_string(),
                label: label.to_string(),
            })
            .collect()
    }

    fn row(id: &str, root: &str) -> PanelRow {
        PanelRow {
            message_id: id.to_string(),
            panel_root: root.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn a_row_belongs_to_the_topic_its_parent_names() {
        let rows = vec![
            row("root-1", "root-1"),
            PanelRow {
                message_id: "h1".to_string(),
                panel_root: "root-1".to_string(),
                ..Default::default()
            },
        ];
        // the root names itself; a host row names the root through its parent.
        assert_eq!(topic_of(&rows, "root-1").as_deref(), Some("root-1"));
        assert_eq!(topic_of(&rows, "h1").as_deref(), Some("root-1"));
    }

    #[test]
    fn a_row_answering_something_outside_a_topic_is_not_in_one() {
        let rows = vec![PanelRow {
            message_id: "plain".to_string(),
            ..Default::default()
        }];
        assert_eq!(topic_of(&rows, "plain"), None, "no panel_root, no topic");
        assert_eq!(topic_of(&rows, ""), None);
        assert_eq!(topic_of(&rows, "gone"), None, "an unknown parent names nothing");
    }

    #[test]
    fn the_answers_message_names_every_speaker() {
        let answers = vec![
            Answer {
                from: "p1".to_string(),
                row: "a1".to_string(),
                body: "我的看法".to_string(),
            },
            Answer {
                from: "p2".to_string(),
                row: "a2".to_string(),
                body: "我不同意".to_string(),
            },
        ];
        let text = answers_message(&answers, &roster(&[("p1", "Alpha"), ("p2", "Beta")]));
        assert_eq!(text, "Alpha：我的看法\n\nBeta：我不同意");
    }

    #[test]
    fn a_label_missing_from_the_roster_falls_back_to_the_id() {
        assert_eq!(label_of(&roster(&[("p1", "Alpha")]), "p9"), "p9");
    }

    // ── stamp_facts: the row a landed `agent_message` becomes ───────────

    const ROOT: &str = "root-1";

    fn root_row() -> PanelRow {
        PanelRow {
            message_id: ROOT.into(),
            kind: chat_kinds::USER_MESSAGE.into(),
            from: "human".into(),
            body: "我们该用哪个存储？".into(),
            mentions: vec!["host".into(), "p1".into(), "p2".into()],
            panel_root: ROOT.into(),
            topic_no: 7,
            ..Default::default()
        }
    }

    fn host_row(id: &str, mentions: &[&str]) -> PanelRow {
        PanelRow {
            message_id: id.into(),
            kind: chat_kinds::AGENT_MESSAGE.into(),
            from: "host".into(),
            body: "@Alpha @Beta 你们怎么看".into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            panel_root: ROOT.into(),
            in_reply_to: ROOT.into(),
            ..Default::default()
        }
    }

    fn answer_row(id: &str, from: &str, to: &str) -> PanelRow {
        PanelRow {
            message_id: id.into(),
            kind: chat_kinds::AGENT_MESSAGE.into(),
            from: from.into(),
            body: "我的看法".into(),
            panel_root: ROOT.into(),
            in_reply_to: to.into(),
            ..Default::default()
        }
    }

    fn panel_roster() -> Vec<RosterEntry> {
        roster(&[("host", "Alpha"), ("p1", "Beta"), ("p2", "Gamma")])
    }

    #[test]
    fn a_host_row_no_longer_wakes_from_prose_at() {
        // ADR-138 D8: prose `@` is not the wake source — `topic` invite is.
        let rows = vec![root_row()];
        let facts = stamp_facts(
            &rows,
            ROOT,
            "host",
            "@Beta @Gamma 你们怎么看",
            &panel_roster(),
            "h1",
        )
        .expect("the host's row is in the topic");
        assert_eq!(facts.root, ROOT);
        assert_eq!(facts.topic_no, 7, "topic_no copied from the root");
        assert!(facts.mentions.is_empty(), "host mentions wait for topic invite");
        assert!(!facts.panel_close);
        assert_eq!(facts.landed.panel_root, ROOT);
        assert_eq!(facts.landed.topic_no, 7);
        assert_eq!(facts.landed.in_reply_to, ROOT);
        assert_eq!(facts.state.round, 1);
        assert_eq!(facts.state.topic_no, 7);
        assert!(facts.state.pending.is_empty());
        assert!(kernel::next_wake(&facts.state, &facts.landed).is_none());
    }

    #[test]
    fn a_participants_row_addresses_nobody_however_it_names() {
        let rows = vec![root_row(), host_row("h1", &["p1", "p2"])];
        let facts = stamp_facts(
            &rows,
            "h1",
            "p1",
            "@Gamma 你也说两句",
            &panel_roster(),
            "a1",
        )
        .expect("a participant's answer is in the topic");
        assert_eq!(facts.root, ROOT);
        assert_eq!(facts.mentions, Vec::<String>::new(), "a participant's `@` is inert");
        assert_eq!(facts.out_of_bounds, vec!["p2"], "but it is audited");
        assert_eq!(facts.landed.in_reply_to, "h1");
        assert_eq!(facts.state.pending, vec!["p2"]);
        assert!(kernel::next_wake(&facts.state, &facts.landed).is_none());
    }

    #[test]
    fn an_at_outside_the_roster_is_audited_and_never_a_mention() {
        let rows = vec![root_row()];
        let facts = stamp_facts(&rows, ROOT, "host", "@Beta @Stranger 你们看", &panel_roster(), "h1")
            .expect("in the topic");
        // D8: prose `@` never becomes a wake mention; strangers stay audit-only.
        assert!(facts.mentions.is_empty());
        assert_eq!(facts.off_list, vec!["stranger"]);
    }

    #[test]
    fn the_hosts_answer_to_a_close_request_is_stamped_as_the_conclusion() {
        // The initiator's close request: a `user_message` carrying the flag.
        let ask = PanelRow {
            kind: chat_kinds::USER_MESSAGE.into(),
            panel_close: true,
            ..answer_row("c1", "human", "h1")
        };
        let rows = vec![root_row(), host_row("h1", &["p1"]), ask];
        let facts = stamp_facts(&rows, "c1", "host", "结论如下", &panel_roster(), "h2")
            .expect("in the topic");
        assert!(facts.panel_close);
        assert!(facts.state.closed);
        assert!(kernel::next_wake(&facts.state, &facts.landed).is_none());
    }

    #[test]
    fn a_row_outside_any_topic_is_told_apart_from_a_topic_whose_root_is_gone() {
        // An ordinary answer: its parent carries no `panel_root`.
        let plain = vec![PanelRow {
            message_id: "m1".into(),
            ..Default::default()
        }];
        assert_eq!(
            stamp_facts(&plain, "m1", "host", "x", &panel_roster(), "m2").err(),
            Some(NotInTopic::Ordinary)
        );
        // A topic row whose root is not among the rows handed in.
        let orphan = vec![PanelRow {
            message_id: "h9".into(),
            kind: chat_kinds::AGENT_MESSAGE.into(),
            from: "host".into(),
            panel_root: "gone-root".into(),
            ..Default::default()
        }];
        assert_eq!(
            stamp_facts(&orphan, "h9", "host", "x", &panel_roster(), "m2").err(),
            Some(NotInTopic::RootMissing)
        );
        // In the topic, but neither host nor participant.
        let rows = vec![root_row()];
        assert_eq!(
            stamp_facts(&rows, ROOT, "somebody-else", "x", &panel_roster(), "m2").err(),
            Some(NotInTopic::Bystander)
        );
    }

    // ── the deliveries a wake plans ─────────────────────────────────────

    fn ctx() -> WakeCtx<'static> {
        WakeCtx {
            chat_session_id: "chat-1",
            repo: "proj/repo",
            rounds_hint: 4,
            prompt: "先给结论",
            topic_no: 12,
        }
    }

    #[test]
    fn a_participant_delivery_is_keyed_by_round_and_addressee_and_comes_from_the_host() {
        let d = participant_delivery(&ctx(), ROOT, "host", "Alpha", "human", "原始问题", 2, "h1", "问题", "p1");
        assert_eq!(d.message_id, format!("panel:{ROOT}:p:h1:p1"));
        assert_eq!(d.from_instance, "host");
        assert_eq!(d.target_instance, "p1");
        assert_eq!(d.kind, chat_kinds::USER_MESSAGE);
        assert_eq!(d.in_reply_to, "h1");
        assert_eq!(d.chat_row_id, "h1");
        assert_eq!(d.has_human, Some(false));
        assert_eq!(d.source_chat_session_id, "chat-1");
        assert_eq!(d.repo, "proj/repo");
        let params: serde_json::Value = serde_json::from_str(&d.params_json).unwrap();
        assert_eq!(params["chat_kind"], chat_kinds::GROUP_PANEL_PARTICIPANT);
        assert_eq!(params["message"], "问题");
        assert_eq!(params["panel"]["root"], ROOT);
        assert_eq!(params["panel"]["role"], "participant");
        assert_eq!(params["panel"]["round"], 2);
        assert_eq!(params["panel"]["topic_no"], 12);
        assert_eq!(params["panel"]["host"]["label"], "Alpha");
        assert_eq!(params["panel"]["initiator"], "human");
        assert_eq!(params["panel"]["root_body"], "原始问题");
    }

    #[test]
    fn a_host_delivery_is_keyed_by_the_answer_set_and_speaks_for_the_initiator() {
        let d = host_delivery(&ctx(), ROOT, "host", roster_json(&panel_roster()), 3, true, "human", "Beta：我的看法", "a2", "h1");
        assert_eq!(d.message_id, format!("panel:{ROOT}:wake:h1:a2"));
        assert_eq!(d.from_instance, "human");
        assert_eq!(d.target_instance, "host");
        assert_eq!(d.in_reply_to, "a2");
        assert_eq!(d.has_human, Some(true));
        let params: serde_json::Value = serde_json::from_str(&d.params_json).unwrap();
        assert_eq!(params["chat_kind"], chat_kinds::GROUP_PANEL_HOST);
        assert_eq!(params["message"], "Beta：我的看法");
        assert_eq!(params["panel"]["round"], 3);
        assert_eq!(params["panel"]["rounds_hint"], 4);
        assert_eq!(params["panel"]["prompt"], "先给结论");
        assert_eq!(params["panel"]["close"], true);
        assert_eq!(params["panel"]["topic_no"], 12);
        assert_eq!(params["panel"]["roster"].as_array().map(|r| r.len()), Some(3));
    }

    /// Plan §10-9: the same host row appended twice plans the same deliveries
    /// — the mailbox key is the idempotency, so the duplicate merges.
    #[test]
    fn the_same_row_stamped_twice_plans_the_same_keys() {
        let rows = vec![root_row()];
        let once = stamp_facts(&rows, ROOT, "host", "@Beta 你们看", &panel_roster(), "h1").unwrap();
        let twice = stamp_facts(&rows, ROOT, "host", "@Beta 你们看", &panel_roster(), "h1").unwrap();
        assert_eq!(once.landed, twice.landed);
        assert_eq!(once.state, twice.state);
    }
}
