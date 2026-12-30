//! The judgement's inputs, assembled and bounded (ADR-137 D2 / D4).
//!
//! Two lists go into one judgement: the agents it may pick and the recent
//! group log it may read. Both are cut here, once, so the call is small and the
//! window is the same one every other reader of the group log gets.

use crate::middleware::common::chat_page::{MAX_PAGE_BYTES, MAX_PAGE_COUNT, apply_page_budget};
use crate::middleware::domain::group_route::kernel::{JudgeInput, RouteCandidate, WindowRow};
use crate::middleware::domain::intent::chat_client::{self, SessionInfo};
use crate::startup::state::SharedState;

/// One body is capped at this many characters before it reaches the model.
pub const ROW_BODY_MAX_CHARS: usize = 512;
/// One agent blurb is capped at this many characters.
pub const BLURB_MAX_CHARS: usize = 160;
/// The whole window is capped at this many characters, newest rows first.
pub const WINDOW_MAX_CHARS: usize = 8 * 1024;

/// What the Gateway knows about the message it is asking about.
#[derive(Debug, Clone)]
pub struct RouteRequest {
    pub chat_session_id: String,
    /// The author: the window is read as them (the user service checks
    /// participation) and the card is handed to them.
    pub author: String,
    /// The human row's `message_id`.
    pub row_id: String,
    pub text: String,
    pub mentions: Vec<String>,
    /// Attachment kinds (labels only — never bytes).
    pub attachment_kinds: Vec<String>,
}

/// The judgement's inputs plus what the Gateway needs to act on the answer.
#[derive(Debug, Clone)]
pub struct RouteContext {
    pub input: JudgeInput,
    /// `candidates` and the target's display name.
    pub labels: Vec<(String, String)>,
    /// The author has already written a newer human row in this session: a
    /// burst is judged once, on its last sentence (ADR-137 D2).
    pub superseded: bool,
}

impl RouteContext {
    pub fn label_of(&self, agent_instance_id: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(id, _)| id == agent_instance_id)
            .map(|(_, label)| label.as_str())
    }
}

fn cap(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// An agent a routing judgement may name — and, for the same reason, the only
/// kind of agent an un-addressed message is ever handed to without a card.
#[derive(Debug, Clone)]
pub struct EligibleAgent {
    pub agent_instance_id: String,
    /// Display name as the group knows it (the instance's name overrides the
    /// package's when it was renamed).
    pub name: String,
    pub blurb: String,
}

/// The agents of this group that could answer if chosen (ADR-137 D4): typed
/// agent participants that are installed **and** may receive an intent from
/// `author` — the delivery's own two rules, through
/// [`may_receive_intent`]. Suggesting a bot that cannot answer is a failed
/// suggestion, so the list is cut by the same rule the delivery applies.
pub async fn eligible_agents(
    state: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    author: &str,
) -> Vec<EligibleAgent> {
    let gw = state.read().await;
    let mut eligible = Vec::new();
    for p in &session.participants {
        if !p.is_agent() {
            continue;
        }
        let Some(key) = gw.resolve_installed_key(p.id()) else {
            tracing::debug!(agent = p.id(), "group route: agent is not installed, not a candidate");
            continue;
        };
        let Some(info) = gw.installed(&key) else {
            continue;
        };
        if !chat_client::may_receive_intent(
            enforce_permissions,
            &info.manifest.permissions,
            &info.manifest.agent_id,
            &info.instance_id,
            author,
        ) {
            tracing::debug!(agent = p.id(), "group route: agent may not receive intents, not a candidate");
            continue;
        }
        eligible.push(EligibleAgent {
            agent_instance_id: p.id().to_string(),
            name: info.name.clone(),
            blurb: cap(&info.manifest.description, BLURB_MAX_CHARS),
        });
    }
    eligible
}

/// Where an un-addressed message goes without a judgement when the group's
/// switch is on (ADR-137 D1): `Some(agent)` = deliver straight to it, `None`
/// = there is something to judge, or nothing to deliver to.
///
/// Two shapes need no model: a group with **one** agent participant (that bot
/// is the only possible answer, and an uninstalled one still fails loudly,
/// as ADR-105 D5 has it), and a group with several participants of which
/// **exactly one** could answer — there is nothing to choose between, and
/// leaving it to a judgement that finds one candidate would hand the message
/// to nobody.
pub async fn direct_target(
    state: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    author: &str,
) -> Option<String> {
    if let Some(sole) = session.sole_live_agent() {
        return Some(sole.to_string());
    }
    let eligible = eligible_agents(state, session, enforce_permissions, author).await;
    (eligible.len() == 1).then(|| eligible[0].agent_instance_id.clone())
}

/// Assemble the judgement's inputs for one un-addressed message.
///
/// Returns `Ok(None)` when there is nothing to judge: fewer than two
/// deliverable agents (a one-bot group is delivered to directly and a group
/// with none is archived). `Err` when the session or the log cannot be read —
/// the caller treats that as "no card", never as a delivery.
pub async fn assemble(
    state: &SharedState,
    port: u16,
    session: &SessionInfo,
    enforce_permissions: bool,
    req: &RouteRequest,
) -> Result<Option<RouteContext>, String> {
    // Candidates: the agents that may both be suggested and delivered to.
    let eligible = eligible_agents(state, session, enforce_permissions, &req.author).await;
    if eligible.len() < 2 {
        return Ok(None);
    }
    let (candidates, labels): (Vec<RouteCandidate>, Vec<(String, String)>) = eligible
        .into_iter()
        .map(|a| {
            (
                RouteCandidate {
                    agent_instance_id: a.agent_instance_id.clone(),
                    label: a.name.clone(),
                    blurb: a.blurb,
                },
                (a.agent_instance_id, a.name),
            )
        })
        .unzip();

    // Window: one page, through the shared bounded read, newest rows kept.
    let page = chat_client::read_messages(
        port,
        &req.chat_session_id,
        &req.author,
        0,
        MAX_PAGE_COUNT,
    )
    .await?;
    let (rows, _) = apply_page_budget(page.get("messages").and_then(|v| v.as_array()), MAX_PAGE_BYTES);
    let mut window_rev: Vec<WindowRow> = Vec::new();
    let mut chars = 0usize;
    let mut superseded = false;
    let mut newest_human_seen = false;
    for row in rows.iter().rev() {
        let from = row.get("from").and_then(|v| v.as_str()).unwrap_or("");
        let kind = row.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let meta = row.get("meta");
        let message_id = meta.and_then(|m| m.get("message_id")).and_then(|v| v.as_str()).unwrap_or("");
        if kind == "user_message" && from == req.author && !newest_human_seen {
            newest_human_seen = true;
            superseded = message_id != req.row_id;
        }
        // Notices and cards are not conversation; empty bodies say nothing.
        let Some(body) = row.get("body").and_then(|v| v.as_str()) else {
            continue;
        };
        if kind != "user_message" && kind != "agent_message" {
            continue;
        }
        let body = cap(body, ROW_BODY_MAX_CHARS);
        if body.trim().is_empty() {
            continue;
        }
        if !window_rev.is_empty() && chars + body.chars().count() > WINDOW_MAX_CHARS {
            break;
        }
        chars += body.chars().count();
        window_rev.push(WindowRow {
            from: from.to_string(),
            body,
        });
    }
    window_rev.reverse();

    let mut utterance = String::new();
    if !req.mentions.is_empty() {
        utterance.push_str(&format!("@{} ", req.mentions.join(" @")));
    }
    if !req.attachment_kinds.is_empty() {
        utterance.push_str(&format!("（附件：{}）", req.attachment_kinds.join("、")));
    }
    utterance.push_str(&req.text);

    Ok(Some(RouteContext {
        input: JudgeInput {
            candidates,
            window: window_rev,
            utterance,
            group_notes: session.route_prompt.clone().filter(|p| !p.trim().is_empty()),
        },
        labels,
        superseded,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_capped_by_characters_not_bytes() {
        let row = "字".repeat(ROW_BODY_MAX_CHARS + 10);
        assert_eq!(cap(&row, ROW_BODY_MAX_CHARS).chars().count(), ROW_BODY_MAX_CHARS);
    }
}
