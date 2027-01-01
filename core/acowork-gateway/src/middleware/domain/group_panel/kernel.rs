//! The 多 Bot 协作 topic's pure core (ADR-138).
//!
//! Nothing here reads the network, the clock or Gateway state: values in,
//! values out. That is what makes the two rules that matter testable on their
//! own — **who a message addressed** (`parse_mentions`, a roster lookup, never a
//! free-text guess) and **what happens next** (`derive` + `next_wake`, a fold
//! over the topic's rows).
//!
//! The whole state machine lives in the transcript. There is no topic table, no
//! session field, no Gateway memory: any restart, any missed trigger, heals on
//! the next row written (ADR-138 D2).

use acowork_core::intent::chat_kinds;

/// One agent a topic may address, with the name the group knows it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterEntry {
    pub id: String,
    pub label: String,
}

/// What one message body addressed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MentionScan {
    /// Roster ids named, in the order they first appear, deduped.
    pub hits: Vec<String>,
    /// Names that are **not** on the roster. Audit only — they never deliver
    /// (ADR-138 D5: an out-of-bounds `@` is a log line, not a `system_notice`).
    pub off_list: Vec<String>,
}

/// Fold a body for `@name` matching: full-width spaces fold to ASCII, and the
/// match is case-insensitive, because a model writing `@小 助手` or `@DATA-bot`
/// means the same participant as the label on the roster.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| if c == '\u{3000}' { ' ' } else { c })
        .collect::<String>()
        .to_lowercase()
}

/// The `@name` occurrences in one body, resolved against the roster.
///
/// A label may contain spaces and punctuation, so this is a scan per label
/// rather than a split on whitespace. A label only counts when it is not
/// followed by another word character — `@数据` must not fire inside `@数据库`.
pub fn parse_mentions(body: &str, roster: &[RosterEntry]) -> MentionScan {
    let text = fold(body);
    let mut hits: Vec<(usize, String)> = Vec::new();
    // Byte spans already claimed by a roster hit, so the off-list pass does not
    // report a known label as a stranger.
    let mut claimed: Vec<(usize, usize)> = Vec::new();
    // Longest label first: with "Data" and "Data Bot" both on the roster,
    // `@Data Bot` names the longer one, and the shorter label's hit lies inside
    // the longer one's span — it is not a second addressee.
    let mut order: Vec<&RosterEntry> = roster.iter().collect();
    order.sort_by_key(|e| std::cmp::Reverse(fold(e.label.trim()).len()));
    for entry in order {
        let label = fold(entry.label.trim());
        if label.is_empty() {
            continue;
        }
        let needle = format!("@{label}");
        let mut from = 0usize;
        while let Some(at) = text[from..].find(&needle) {
            let start = from + at;
            let end = start + needle.len();
            let boundary = text[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            let inside_a_longer_hit = claimed.iter().any(|(s, e)| start >= *s && end <= *e);
            if boundary && !inside_a_longer_hit {
                claimed.push((start, end));
                if !hits.iter().any(|(_, id)| id == &entry.id) {
                    hits.push((start, entry.id.clone()));
                }
            }
            from = end;
        }
    }
    hits.sort_by_key(|(at, _)| *at);

    let mut off_list: Vec<String> = Vec::new();
    for (at, _) in text.match_indices('@') {
        if claimed.iter().any(|(s, e)| at >= *s && at < *e) {
            continue;
        }
        let name: String = text[at + 1..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        if !name.is_empty() && !off_list.contains(&name) {
            off_list.push(name);
        }
    }

    MentionScan {
        hits: hits.into_iter().map(|(_, id)| id).collect(),
        off_list,
    }
}

/// One chat row as the topic sees it. `context` builds these from the user
/// service's JSON; the kernel never touches JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelRow {
    pub message_id: String,
    /// `user_message` / `agent_message` / anything else (ignored).
    pub kind: String,
    pub from: String,
    pub body: String,
    /// `meta.mentions` — for a host row, written by `topic` invite
    /// (`set_message_mentions`); prose `@` no longer stamps wakes (ADR-138 D8).
    pub mentions: Vec<String>,
    /// `meta.panel_root`.
    pub panel_root: String,
    /// `meta.topic_no` (ADR-138 D9). `0` = absent / legacy.
    pub topic_no: u32,
    /// `meta.panel_close`: on a `user_message` the initiator asked to conclude;
    /// on the host's `agent_message` the conclusion itself.
    pub panel_close: bool,
    pub in_reply_to: String,
}

impl PanelRow {
    pub fn is_agent(&self) -> bool {
        self.kind == chat_kinds::AGENT_MESSAGE
    }
}

/// One participant's answer to the round the host just asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub from: String,
    pub row: String,
    pub body: String,
}

/// The topic, folded out of its rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PanelState {
    /// The root row's `message_id`: the topic's identity.
    pub root: String,
    /// ADR-138 D9: human-facing short code copied from the root row (`0` = none).
    pub topic_no: u32,
    /// The root row's `from` — the human who opened the topic, and the **only**
    /// one who can close it (ADR-138 D3).
    pub initiator: String,
    /// `mentions[0]` of the root row.
    pub host: String,
    /// `mentions[1..]` of the root row, deduped.
    pub participants: Vec<String>,
    /// The root row's body — what the topic was opened to ask, carried into a
    /// participant's prompt so it need not read the group log to find it.
    pub root_body: String,
    /// Host turns spoken so far.
    pub round: u32,
    /// The latest host row — the round currently on the table.
    pub host_row: Option<String>,
    /// Participants named by the latest host row that have no answer yet.
    pub pending: Vec<String>,
    /// Answers received for the latest host row, in log order.
    pub answers: Vec<Answer>,
    /// The host's conclusion row was written.
    pub closed: bool,
    /// The initiator asked for the conclusion and it is not written yet.
    pub close_requested: bool,
    /// A root row was found in the rows handed in — without it there is no
    /// topic to reason about (a truncated page, a foreign id: both fail silent).
    pub opened: bool,
}

/// What the Gateway should deliver now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wake {
    /// Deliver to each participant the host named. `row` is the host row — the
    /// coordinate those deliveries thread under, and their idempotency key.
    Participants {
        row: String,
        round: u32,
        targets: Vec<String>,
    },
    /// Put the answers collected for `after` (the host row) in front of the
    /// host. `row` is the last answer row: what the wake threads under, and —
    /// being distinct per answer set — what makes a re-wake a different turn
    /// while a duplicate trigger stays the same one.
    Host {
        row: String,
        after: String,
        round: u32,
        answers: Vec<Answer>,
    },
}

fn push_unique(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|x| x == id) {
        list.push(id.to_string());
    }
}

/// Fold every row of one topic into its state.
///
/// Rows are read in log order (oldest first). Anything belonging to another
/// topic is ignored; a row that names the root is the root.
pub fn derive(rows: &[PanelRow], root: &str) -> PanelState {
    let mut st = PanelState {
        root: root.to_string(),
        ..Default::default()
    };
    for row in rows {
        let in_topic = row.panel_root == root || row.message_id == root;
        if !in_topic {
            continue;
        }
        if row.message_id == root {
            st.opened = true;
            st.initiator = row.from.clone();
            st.root_body = row.body.clone();
            st.topic_no = row.topic_no;
            let mut mentioned = row.mentions.iter();
            if let Some(host) = mentioned.next() {
                st.host = host.clone();
            }
            for id in mentioned {
                if *id != st.host {
                    push_unique(&mut st.participants, id);
                }
            }
            continue;
        }
        if row.kind == chat_kinds::USER_MESSAGE {
            // Only the initiator's request moves the topic: another human's
            // `panel_close` cannot end somebody else's topic (ADR-138 D3).
            if row.panel_close && row.from == st.initiator {
                st.close_requested = true;
            }
            continue;
        }
        if !row.is_agent() {
            continue;
        }
        if !st.host.is_empty() && row.from == st.host {
            st.round += 1;
            st.host_row = Some(row.message_id.clone());
            st.pending.clear();
            for id in &row.mentions {
                if st.participants.contains(id) {
                    push_unique(&mut st.pending, id);
                }
            }
            st.answers.clear();
            // A host row after a conclusion re-opens the topic: the initiator
            // asked again and the host answered.
            st.closed = row.panel_close;
            // The conclusion also answers the close request, so a later host
            // row is not stamped as one unless the initiator asks again.
            if row.panel_close {
                st.close_requested = false;
            }
            continue;
        }
        if st.participants.contains(&row.from) {
            // An answer is the row that threads under the host row that asked.
            // An empty coordinate counts too: the round must not hang on a
            // field the writer did not fill.
            let for_this_round = st.host_row.as_deref().is_none_or(|host_row| {
                row.in_reply_to.is_empty() || row.in_reply_to == host_row
            });
            if for_this_round && st.pending.iter().any(|p| p == &row.from) {
                st.pending.retain(|p| p != &row.from);
                st.answers.push(Answer {
                    from: row.from.clone(),
                    row: row.message_id.clone(),
                    body: row.body.clone(),
                });
            }
        }
    }
    st
}

/// What to deliver now that `landed` was written into the topic.
///
/// Two rules, and the reason each is `None` matters as much as the wake:
/// a host row that named nobody is *silence*, not closure (ADR-138 D2); and a
/// partial round waits for its last answer — nothing else wakes the host, so a
/// topic with an answer it never got is closed by the initiator's request or
/// not at all (ADR-138 D7 as implemented).
pub fn next_wake(state: &PanelState, landed: &PanelRow) -> Option<Wake> {
    if !state.opened || state.closed {
        return None;
    }
    let host_row = state.host_row.clone()?;
    if landed.is_agent() && landed.from == state.host && landed.message_id == host_row {
        return (!state.pending.is_empty()).then(|| Wake::Participants {
            row: host_row.clone(),
            round: state.round,
            targets: state.pending.clone(),
        });
    }
    // An answer: one host turn per round, so only a complete round wakes.
    if landed.is_agent()
        && state.participants.contains(&landed.from)
        && state.pending.is_empty()
        && !state.answers.is_empty()
    {
        return Some(Wake::Host {
            row: state.answers.last()?.row.clone(),
            after: host_row,
            round: state.round + 1,
            answers: state.answers.clone(),
        });
    }
    None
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

    fn row(id: &str, kind: &str, from: &str, root: &str) -> PanelRow {
        PanelRow {
            message_id: id.to_string(),
            kind: kind.to_string(),
            from: from.to_string(),
            panel_root: root.to_string(),
            ..Default::default()
        }
    }

    fn host_row(id: &str, host: &str, root: &str, mentions: &[&str]) -> PanelRow {
        PanelRow {
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            ..row(id, chat_kinds::AGENT_MESSAGE, host, root)
        }
    }

    fn answer(id: &str, from: &str, root: &str, to: &str, body: &str) -> PanelRow {
        PanelRow {
            body: body.to_string(),
            in_reply_to: to.to_string(),
            ..row(id, chat_kinds::AGENT_MESSAGE, from, root)
        }
    }

    fn root_row(id: &str, from: &str, mentions: &[&str]) -> PanelRow {
        PanelRow {
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            ..row(id, chat_kinds::USER_MESSAGE, from, id)
        }
    }

    // ── parse_mentions (plan §10-8) ──────────────────────────────────────

    #[test]
    fn parse_mentions_hits_the_roster_only() {
        let r = roster(&[("a", "Alpha"), ("b", "Beta")]);
        let scan = parse_mentions("@Alpha @Beta 你们怎么看", &r);
        assert_eq!(scan.hits, vec!["a", "b"]);
        assert!(scan.off_list.is_empty());
    }

    #[test]
    fn parse_mentions_keeps_a_name_with_spaces_and_punctuation() {
        let r = roster(&[("a", "数据-Bot v2"), ("b", "Beta")]);
        let scan = parse_mentions("@数据-Bot v2，请回答", &r);
        assert_eq!(scan.hits, vec!["a"]);
    }

    #[test]
    fn parse_mentions_counts_a_name_once() {
        let r = roster(&[("a", "Alpha")]);
        let scan = parse_mentions("@Alpha 你先说；@Alpha 再说一次", &r);
        assert_eq!(scan.hits, vec!["a"]);
    }

    #[test]
    fn parse_mentions_reports_strangers_off_list() {
        let r = roster(&[("a", "Alpha")]);
        let scan = parse_mentions("@Alpha 和 @Gamma 谁来", &r);
        assert_eq!(scan.hits, vec!["a"]);
        assert_eq!(scan.off_list, vec!["gamma"]);
    }

    #[test]
    fn parse_mentions_folds_case_and_full_width_space() {
        let r = roster(&[("a", "Data Bot")]);
        let scan = parse_mentions("@data\u{3000}bot 你看", &r);
        assert_eq!(scan.hits, vec!["a"]);
        assert!(scan.off_list.is_empty());
    }

    #[test]
    fn parse_mentions_does_not_fire_inside_a_longer_word() {
        let r = roster(&[("a", "数据")]);
        let scan = parse_mentions("@数据库 怎么办", &r);
        assert!(scan.hits.is_empty());
        assert_eq!(scan.off_list, vec!["数据库"]);
    }

    #[test]
    fn parse_mentions_prefers_the_longest_label_when_one_is_a_prefix_of_the_other() {
        // "Data" is a prefix of "Data Bot": `@Data Bot` is one addressee, not
        // two, and the shorter label's hit is swallowed by the longer one's.
        let r = roster(&[("a", "Data"), ("b", "Data Bot")]);
        let scan = parse_mentions("@Data Bot 你看", &r);
        assert_eq!(scan.hits, vec!["b"]);
        assert!(scan.off_list.is_empty());
        // The short label on its own still fires.
        let scan = parse_mentions("@Data 你看", &r);
        assert_eq!(scan.hits, vec!["a"]);
    }

    // ── derive + next_wake (plan §10-7) ──────────────────────────────────

    const ROOT: &str = "root-1";

    #[test]
    fn derive_of_an_empty_topic_has_nothing_to_wake() {
        let st = derive(&[], ROOT);
        assert!(!st.opened);
        assert!(next_wake(&st, &root_row(ROOT, "human", &[])).is_none());
    }

    #[test]
    fn derive_of_the_root_row_alone_has_roster_and_no_wake() {
        let rows = vec![root_row(ROOT, "human", &["host", "p1", "p2"])];
        let st = derive(&rows, ROOT);
        assert_eq!(st.initiator, "human");
        assert_eq!(st.host, "host");
        assert_eq!(st.participants, vec!["p1", "p2"]);
        assert_eq!(st.round, 0);
        assert!(next_wake(&st, &rows[0]).is_none());
    }

    #[test]
    fn host_naming_two_wakes_both() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1", "p2"]),
            host_row("h1", "host", ROOT, &["p1", "p2"]),
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.round, 1);
        assert_eq!(st.pending, vec!["p1", "p2"]);
        assert_eq!(
            next_wake(&st, &rows[1]),
            Some(Wake::Participants {
                row: "h1".to_string(),
                round: 1,
                targets: vec!["p1".to_string(), "p2".to_string()],
            })
        );
    }

    #[test]
    fn one_answer_waits_for_the_other() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1", "p2"]),
            host_row("h1", "host", ROOT, &["p1", "p2"]),
            answer("a1", "p1", ROOT, "h1", "我的看法"),
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.pending, vec!["p2"]);
        assert_eq!(st.answers.len(), 1);
        assert!(next_wake(&st, &rows[2]).is_none());
        // No fallback: a row that is not the missing answer wakes nobody
        // (ADR-138 D7) — the topic waits for the initiator to close it.
        let notice = row("n1", chat_kinds::SYSTEM_NOTICE, "system", ROOT);
        assert!(next_wake(&st, &notice).is_none());
    }

    #[test]
    fn the_last_answer_wakes_the_host_once_with_both() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1", "p2"]),
            host_row("h1", "host", ROOT, &["p1", "p2"]),
            answer("a1", "p1", ROOT, "h1", "我的看法"),
            answer("a2", "p2", ROOT, "h1", "我不同意"),
        ];
        let st = derive(&rows, ROOT);
        assert!(st.pending.is_empty());
        let wake = next_wake(&st, &rows[3]).expect("host is woken");
        match wake {
            Wake::Host { row, after, round, answers } => {
                assert_eq!(row, "a2");
                assert_eq!(after, "h1");
                assert_eq!(round, 2);
                assert_eq!(answers.len(), 2);
                assert_eq!(answers[0].from, "p1");
                assert_eq!(answers[1].body, "我不同意");
            }
            other => panic!("expected a host wake, got {other:?}"),
        }
    }

    #[test]
    fn a_host_row_naming_nobody_is_silence_not_closure() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            answer("a1", "p1", ROOT, "h1", "我的看法"),
            host_row("h2", "host", ROOT, &[]),
        ];
        let st = derive(&rows, ROOT);
        assert!(!st.closed);
        assert!(st.pending.is_empty());
        assert!(next_wake(&st, &rows[3]).is_none());
        // The topic is still open: the initiator can simply ask again.
        assert!(st.opened);
    }

    #[test]
    fn a_conclusion_closes_the_topic_and_nothing_wakes() {
        let mut conclusion = host_row("h2", "host", ROOT, &[]);
        conclusion.panel_close = true;
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            answer("a1", "p1", ROOT, "h1", "我的看法"),
            conclusion,
        ];
        let st = derive(&rows, ROOT);
        assert!(st.closed);
        assert!(next_wake(&st, &rows[3]).is_none());
    }

    #[test]
    fn the_initiator_close_request_is_recorded_and_stamped_true() {
        let mut ask = row("c1", chat_kinds::USER_MESSAGE, "human", ROOT);
        ask.panel_close = true;
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            ask,
        ];
        let st = derive(&rows, ROOT);
        assert!(st.close_requested);
        assert!(!st.closed);
    }

    #[test]
    fn another_humans_close_request_cannot_end_this_topic() {
        let mut ask = row("c1", chat_kinds::USER_MESSAGE, "other-human", ROOT);
        ask.panel_close = true;
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            ask,
        ];
        let st = derive(&rows, ROOT);
        assert!(!st.close_requested);
        // and the state is otherwise exactly what it was before that row
        let before = derive(&rows[..2], ROOT);
        assert_eq!(st.round, before.round);
        assert_eq!(st.pending, before.pending);
        assert_eq!(st.answers, before.answers);
    }

    #[test]
    fn a_participants_at_addresses_nobody() {
        // ADR-138 D5 / §10-5: a participant's `@` (of another participant, of
        // the host, of anybody) delivers nothing. The row still counts as that
        // participant's answer — only its `mentions` are inert.
        let mut speaking_out_of_turn = answer("a1", "p1", ROOT, "h1", "@p2 你也说两句");
        speaking_out_of_turn.mentions = vec!["p2".to_string()];
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1", "p2"]),
            host_row("h1", "host", ROOT, &["p1", "p2"]),
            speaking_out_of_turn,
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.pending, vec!["p2"], "p1's `@` did not queue p2 behind it");
        match next_wake(&st, &rows[2]) {
            None => {}
            Some(wake) => panic!("a participant's `@` must wake nobody: {wake:?}"),
        }
    }

    #[test]
    fn the_stamped_conclusion_answers_the_close_request_once() {
        // The Gateway stamps `panel_close` on the answer the close request
        // bought, and that stamp also spends the request: a host row written
        // afterwards is an ordinary round again, and the topic re-opens.
        let mut ask = row("c1", chat_kinds::USER_MESSAGE, "human", ROOT);
        ask.panel_close = true;
        let mut conclusion = host_row("h2", "host", ROOT, &[]);
        conclusion.panel_close = true;
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            ask,
            conclusion,
        ];
        let st = derive(&rows, ROOT);
        assert!(st.closed);
        assert!(!st.close_requested);

        let mut reopened = rows.clone();
        reopened.push(host_row("h3", "host", ROOT, &["p1"]));
        let st = derive(&reopened, ROOT);
        assert!(!st.closed, "a later host row is a new round, not a conclusion");
        assert!(!st.close_requested);
    }

    #[test]
    fn a_host_row_after_the_answers_starts_the_next_round_fresh() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1", "p2"]),
            host_row("h1", "host", ROOT, &["p1", "p2"]),
            answer("a1", "p1", ROOT, "h1", "我的看法"),
            answer("a2", "p2", ROOT, "h1", "我不同意"),
            host_row("h2", "host", ROOT, &["p1"]),
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.round, 2);
        assert_eq!(st.host_row.as_deref(), Some("h2"));
        assert_eq!(st.pending, vec!["p1"]);
        assert!(st.answers.is_empty());
    }

    #[test]
    fn a_stale_answer_does_not_count_for_the_new_round() {
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            host_row("h1", "host", ROOT, &["p1"]),
            answer("a1", "p1", ROOT, "h1", "第一轮"),
            host_row("h2", "host", ROOT, &["p1"]),
            answer("late", "p1", ROOT, "h1", "第一轮迟到的重复"),
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.pending, vec!["p1"]);
        assert!(st.answers.is_empty());
    }

    #[test]
    fn rows_of_another_topic_are_ignored() {
        let mut other = host_row("x1", "host", "other-root", &["p1"]);
        other.message_id = "x1".to_string();
        let rows = vec![
            root_row(ROOT, "human", &["host", "p1"]),
            other,
            host_row("h1", "host", ROOT, &["p1"]),
        ];
        let st = derive(&rows, ROOT);
        assert_eq!(st.round, 1);
        assert_eq!(st.host_row.as_deref(), Some("h1"));
    }
}
