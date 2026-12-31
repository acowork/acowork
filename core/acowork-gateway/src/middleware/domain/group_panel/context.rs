//! The topic's inputs, assembled and bounded (ADR-138 D2 / §5.1).
//!
//! A topic has no table and no session field: its whole state is its rows, so
//! every decision starts by reading the topic's rows out of the group log —
//! paged back from the newest row until the root is in hand, and budgeted on
//! the topic's own rows only ([`topic_rows`]). The roster comes from the same
//! cut delivery uses ([`crate::middleware::domain::intent::eligible_agents`])
//! instead of a second lookup.

use crate::middleware::common::chat_page::{MAX_PAGE_BYTES, MAX_PAGE_COUNT, apply_page_budget};
use crate::middleware::domain::group_panel::kernel::{self, PanelRow, PanelState, RosterEntry};
use crate::middleware::domain::intent::chat_client::{self, SessionInfo};
use crate::middleware::domain::intent::eligible_agents::eligible_agents;
use crate::startup::state::SharedState;

/// One chat row as the topic sees it, from the user service's JSON.
///
/// Rows that carry no `meta.message_id` are not conversation: nothing can
/// thread under them or name them as an answer.
fn row_from_json(row: &serde_json::Value) -> Option<PanelRow> {
    let meta = row.get("meta");
    let text = |key: &str| -> String {
        meta.and_then(|m| m.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let message_id = text("message_id");
    if message_id.is_empty() {
        return None;
    }
    Some(PanelRow {
        message_id,
        kind: row
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        from: row
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        body: row
            .get("body")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        mentions: meta
            .and_then(|m| m.get("mentions"))
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        panel_root: text("panel_root"),
        panel_close: meta
            .and_then(|m| m.get("panel_close"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        in_reply_to: text("in_reply_to"),
    })
}

/// How far back a topic read pages before it gives up: five pages = 250
/// rows. Still a bounded read (ADR-096) — a deeper one than a single page,
/// spent only on a panel group's agent rows.
pub const MAX_TOPIC_PAGES: usize = 5;

fn id_of(row: &serde_json::Value) -> String {
    row.get("meta")
        .and_then(|m| m.get("message_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn panel_root_of(row: &serde_json::Value) -> String {
    row.get("meta")
        .and_then(|m| m.get("panel_root"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// The rows of the topic `anchor` belongs to, oldest row first — the order
/// [`kernel::derive`] folds in.
///
/// `anchor` is any row of the topic: the root itself, or a row that names the
/// root in `meta.panel_root`. The group log is paged back from the newest row
/// until both the anchor and the root are in hand (or the log ends, or
/// [`MAX_TOPIC_PAGES`]), so a topic older than the newest page is read whole
/// instead of failing to open — in a busy group that is the normal case, not
/// an error.
///
/// The byte budget is then spent on the topic's own rows only: the group's
/// other traffic, which is what pushed the root out of the newest page in the
/// first place, costs nothing. A topic row that still falls outside the budget
/// is dropped; the anchor and the root never are.
///
/// `who` is the reader, and the user service checks participation against it.
/// Empty = the anchor is not part of any topic (or could not be found).
pub async fn topic_rows(
    port: u16,
    chat_session_id: &str,
    who: &str,
    anchor: &str,
) -> Result<Vec<PanelRow>, String> {
    if anchor.is_empty() {
        return Ok(Vec::new());
    }
    // Oldest-first throughout: `read_messages` returns a window in log order,
    // so each older page is prepended to what is already held and the result
    // is the order `kernel::derive` folds in.
    let mut raw: Vec<serde_json::Value> = Vec::new();
    let mut offset = 0usize;
    let mut root: Option<String> = None;
    // The anchor was found and is an ordinary row: no topic to read for.
    let mut plain = false;
    for _ in 0..MAX_TOPIC_PAGES {
        let page =
            chat_client::read_messages(port, chat_session_id, who, offset, MAX_PAGE_COUNT)
                .await?;
        let Some(msgs) = page.get("messages").and_then(|v| v.as_array()) else {
            break;
        };
        let got = msgs.len();
        let mut held = msgs.clone();
        held.extend(raw);
        raw = held;
        if root.is_none()
            && let Some(found) = raw.iter().find(|r| id_of(r) == anchor)
        {
            let named = panel_root_of(found);
            if named.is_empty() {
                // A parent with no `panel_root` is not part of any topic: the
                // row is an ordinary answer.
                plain = true;
            } else {
                root = Some(named);
            }
        }
        let done = plain
            || root
                .as_ref()
                .is_some_and(|rt| raw.iter().any(|r| id_of(r) == *rt));
        if got < MAX_PAGE_COUNT || done {
            break;
        }
        // Advance by what the page RETURNED, not by a budgeted count: a
        // skipped row here would be a hole in the topic.
        offset += got;
    }
    let Some(root) = root.filter(|_| !plain) else {
        return Ok(Vec::new());
    };
    // Already oldest first — the order both the budget (it spends from the
    // newest) and `kernel::derive` expect.
    let topic: Vec<serde_json::Value> = raw
        .iter()
        .filter(|r| id_of(r) == root || panel_root_of(r) == root)
        .cloned()
        .collect();
    let (kept, _) = apply_page_budget(Some(&topic), MAX_PAGE_BYTES);
    let kept_ids: std::collections::HashSet<String> = kept.iter().map(id_of).collect();
    // The anchor and the root survive the budget: each is older than every
    // kept row, so each goes in front of them.
    let mut out: Vec<serde_json::Value> = topic
        .iter()
        .filter(|r| {
            let id = id_of(r);
            (id == root || id == anchor) && !kept_ids.contains(&id)
        })
        .cloned()
        .collect();
    out.extend(kept);
    Ok(out.iter().filter_map(row_from_json).collect())
}

/// How many `in_reply_to` hops [`topic_root_of_reply`] walks: a row inside a
/// topic names it directly, a round block names the row that started its round
/// — two hops cover both, the third is slack.
const REPLY_HOPS: usize = 3;

/// The topic `anchor` reaches by its `in_reply_to` chain, if any.
///
/// This is how a human's reply joins a topic (ADR-138 §4 rule 4): the human
/// answers a row of the topic, and that row — or the row it points back to —
/// names the root. `None` = an ordinary reply in no topic.
pub async fn topic_root_of_reply(
    port: u16,
    chat_session_id: &str,
    who: &str,
    anchor: &str,
) -> Option<String> {
    let mut next = anchor.to_string();
    for _ in 0..REPLY_HOPS {
        if next.is_empty() {
            return None;
        }
        let row = chat_client::message_by_id(port, chat_session_id, who, &next)
            .await
            .ok()
            .flatten()?;
        let meta = row.get("meta");
        if let Some(root) = meta
            .and_then(|m| m.get("panel_root"))
            .and_then(|v| v.as_str())
            .filter(|r| !r.is_empty())
        {
            return Some(root.to_string());
        }
        next = meta
            .and_then(|m| m.get("in_reply_to"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
    }
    None
}

/// One topic's state, folded from the log.
///
/// `opened` is false when `root` names no row of this session — the caller
/// decides whether that is a refusal.
pub async fn topic_state(
    port: u16,
    chat_session_id: &str,
    who: &str,
    root: &str,
) -> Result<PanelState, String> {
    let rows = topic_rows(port, chat_session_id, who, root).await?;
    Ok(kernel::derive(&rows, root))
}

/// May this agent receive an intent from `author` right now?
///
/// The delivery's own two rules — installed, and permitted to hear from the
/// sender — through the same [`may_receive_intent`] gate the routing judgement
/// and the fan-out use. A host that named somebody these rules refuse is not
/// an error: the round simply goes without that opinion.
///
/// [`may_receive_intent`]: chat_client::may_receive_intent
pub async fn may_deliver(
    state: &SharedState,
    enforce_permissions: bool,
    agent_instance_id: &str,
    author: &str,
) -> bool {
    let gw = state.read().await;
    let Some(key) = gw.resolve_installed_key(agent_instance_id) else {
        return false;
    };
    let Some(info) = gw.installed(&key) else {
        return false;
    };
    chat_client::may_receive_intent(
        enforce_permissions,
        &info.manifest.permissions,
        &info.manifest.agent_id,
        &info.instance_id,
        author,
    )
}

/// The topic's roster: the agents a host row may name, with the label the
/// Runtime's prompt block draws.
///
/// An id the group no longer knows (uninstalled, or not deliverable) falls back
/// to its own id: a missing display name must never cost the round.
pub async fn roster(
    state: &SharedState,
    session: &SessionInfo,
    enforce_permissions: bool,
    author: &str,
    ids: &[String],
) -> Vec<RosterEntry> {
    let eligible = eligible_agents(state, session, enforce_permissions, author).await;
    ids.iter()
        .map(|id| RosterEntry {
            id: id.clone(),
            label: eligible
                .iter()
                .find(|a| &a.agent_instance_id == id)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| id.clone()),
        })
        .collect()
}
