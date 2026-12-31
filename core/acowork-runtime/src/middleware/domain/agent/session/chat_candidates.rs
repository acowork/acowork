//! Session visibility rule for a Chat surface (ADR-099 D5 / ADR-135 §9).
//!
//! `GET /sessions?chat_session_id=&surface=` lists the execution sessions a
//! Chat surface is allowed to know about, so the filter — not the prompt — is
//! where isolation lives. It is a pure function over the session-meta rows,
//! kept apart from `SessionManager` so the rule can be tested against synthetic
//! rows:
//!
//! - **1:1** — the chat belongs to one human. Visible are the sessions bound to
//!   this chat and the sessions that human started by hand (unbound, same
//!   owner). Another account's sessions are invisible, whatever their binding.
//! - **group** — membership *is* the permission (design 27 §8.2): only sessions
//!   bound to this group chat **and initiated by the speaker**. A group
//!   executing session belongs to the participant who started it (ADR-076
//!   §决策 4: one initiator, no multi-user session), and a 1:1 chat's session
//!   must never list in a group, nor a group's in a 1:1 chat.

use crate::middleware::domain::conversation::SessionMeta;

/// Which surface the Chat session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateSurface {
    /// 1:1 chat between one human and this agent.
    Direct,
    /// Group chat (`user_group` / `project_group`).
    Group,
}

/// Read the intent-routing index (ADR-106 D11): which sessions own an intent
/// context, and which of those contexts are over.
///
/// Read off disk deliberately outside the `SessionManager` lock. An
/// unavailable store reads as "no bindings": the listing loses its terminal
/// exclusions, which costs one stale row — never a wrong route.
pub fn scan_bindings(work_dir: &str) -> Vec<acowork_core::session_meta::IntentBinding> {
    match crate::middleware::domain::conversation::session_meta_store(
        &std::path::Path::new(work_dir).join("conversations"),
    ) {
        Ok(store) => store.intent_bindings().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "intent bindings unavailable — listing built without terminal marks");
            Vec::new()
        }),
        Err(e) => {
            tracing::warn!(error = %e, "intent bindings unreadable — listing built without terminal marks");
            Vec::new()
        }
    }
}

/// Everything the filter needs besides the meta row.
pub struct CandidateQuery<'a> {
    pub chat_session_id: &'a str,
    /// The reading human, taken from the Gateway-injected scope headers — never
    /// from the query string. `None` = local mode (no accounts to attribute).
    pub owner_user_id: Option<&'a str>,
    pub surface: CandidateSurface,
    /// ADR-138 §7.1: the group-discussion topic being listed for. Non-empty =
    /// only runs stamped with that same `panel_root` are visible; a run with
    /// no topic never is. Empty = no topic filter (every non-panel listing).
    pub panel_root: Option<&'a str>,
}

/// The permission filter behind `GET /sessions?chat_session_id=&surface=`.
#[derive(Debug, Clone)]
pub struct ChatScopeRule {
    pub chat_session_id: String,
    /// The reading human, taken from the Gateway-injected scope headers — never
    /// from the query string. `None` = local mode (no accounts to attribute).
    pub owner_user_id: Option<String>,
    pub surface: CandidateSurface,
    /// ADR-138 §7.1: the group-discussion topic being listed for, if any.
    pub panel_root: Option<String>,
    /// Sessions whose PM task already reached a terminal state: not addressable
    /// again, so not listable either.
    pub terminal_session_ids: std::collections::HashSet<String>,
}

impl ChatScopeRule {
    /// May this session be listed for this chat, to this reader?
    ///
    /// Exactly the visibility rule — terminal exclusion, chat binding, initiator
    /// ownership — with no display policy on top. Ordering, paging, and how far
    /// back to look are the listing's business; this only says what is legal.
    pub fn allows(&self, meta: &SessionMeta) -> bool {
        if self.terminal_session_ids.contains(&meta.session_id) {
            return false;
        }
        let query = CandidateQuery {
            chat_session_id: &self.chat_session_id,
            owner_user_id: self.owner_user_id.as_deref(),
            surface: self.surface,
            panel_root: self.panel_root.as_deref(),
        };
        is_visible(meta, &query)
    }
}

/// The two visibility rules, in one place: a session bound to *another* chat is
/// invisible on every surface, which is what keeps a group's `Members`-visible
/// sessions out of an unrelated private chat's list.
///
/// Everything is also gated on the initiator: a session somebody else started
/// is not this reader's business on any surface. An ownerless session
/// (pre-accounts, local mode) stays visible — there is nobody it could belong
/// to instead.
fn is_visible(meta: &SessionMeta, query: &CandidateQuery<'_>) -> bool {
    // ADR-138 §7.1: a topic listing sees only that topic's runs. Two topics of
    // one group share an initiator (the host agent opened both), so ownership
    // cannot tell them apart — the topic stamp can. A run with no stamp is in
    // no topic and therefore in no *this* topic.
    if let Some(root) = query.panel_root.filter(|r| !r.is_empty())
        && meta.panel_root.as_deref() != Some(root)
    {
        return false;
    }
    let bound = meta.chat_session_id.as_deref();
    if bound == Some(query.chat_session_id) {
        return is_own(meta, query);
    }
    match query.surface {
        CandidateSurface::Group => false,
        CandidateSurface::Direct => {
            // Unbound sessions are the human's own manual sessions, so an
            // unowned one is not theirs to list: responder sessions the
            // agent started on its own have no initiator to match, and
            // handing those to every account is what made history look
            // shared.
            bound.is_none() && meta.initiator.is_some() && is_own(meta, query)
        }
    }
}

/// ADR-076 §决策 4: the session was initiated by the reading human (or by
/// nobody, which predates the notion).
fn is_own(meta: &SessionMeta, query: &CandidateQuery<'_>) -> bool {
    match (meta.initiator.as_deref(), query.owner_user_id) {
        (None, _) => true,
        (Some(initiator), Some(speaker)) => initiator == speaker,
        // An owned session with no known speaker fails CLOSED: "we cannot
        // tell who is asking" must not mean "show them everybody's runs". A
        // local-mode deployment never reaches this arm — with no accounts,
        // no session carries an initiator — so the only turns affected are
        // the degenerate ones (an older Gateway that sent no `from`), and for
        // those the router opens a session of its own instead of guessing.
        (Some(_), None) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "chat-1";
    const ALICE: &str = "alice";

    fn meta(session_id: &str, title: &str, active: &str, bound: Option<&str>, owner: Option<&str>) -> SessionMeta {
        SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 3,
            session_id: session_id.to_string(),
            agent_id: "com.acowork.test".to_string(),
            created_at: "2026-10-01T00:00:00+00:00".to_string(),
            initiator: owner.map(str::to_string),
            visibility: None,
            chat_session_id: bound.map(str::to_string),
            panel_root: None,
            title: Some(title.to_string()),
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            shell_approval_threshold: None,
            todos: None,
            tool_policy: None,
            message_count: 1,
            last_active_at: active.to_string(),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
            model_usage: None,
            title_source: None,
        }
    }

    fn rule(surface: CandidateSurface, terminal: &[&str]) -> ChatScopeRule {
        ChatScopeRule {
            chat_session_id: CHAT.to_string(),
            owner_user_id: Some(ALICE.to_string()),
            surface,
            panel_root: None,
            terminal_session_ids: terminal.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// The rule is the permission, so the answers it must never give are
    /// "somebody else's run" and "work that is already over".
    #[test]
    fn chat_scope_rule_keeps_other_people_and_finished_work_out() {
        let rows = [
            ("mine".to_string(), meta("mine", "Mine", "2026-10-21T10:00:00+00:00", Some(CHAT), Some(ALICE))),
            ("bobs".to_string(), meta("bobs", "Bob", "2026-10-21T10:00:00+00:00", Some(CHAT), Some("bob"))),
            ("finished".to_string(), meta("finished", "Done", "2026-10-21T10:00:00+00:00", Some(CHAT), Some(ALICE))),
        ];
        let rule = rule(CandidateSurface::Direct, &["finished"]);
        assert!(rule.allows(&rows[0].1));
        assert!(!rule.allows(&rows[1].1));
        assert!(!rule.allows(&rows[2].1));
    }

    /// The two surfaces differ on exactly one axis: a manual (unbound) session
    /// is the reader's private property, so a group must not list it.
    #[test]
    fn chat_scope_rule_differs_between_surfaces_only_on_manual_sessions() {
        let manual = meta("manual", "Manual", "2026-10-21T10:00:00+00:00", None, Some(ALICE));
        assert!(rule(CandidateSurface::Direct, &[]).allows(&manual));
        assert!(!rule(CandidateSurface::Group, &[]).allows(&manual));
        // An unowned manual session is nobody's private property to list.
        let ownerless = meta("ownerless", "Agent run", "2026-10-21T10:00:00+00:00", None, None);
        assert!(!rule(CandidateSurface::Direct, &[]).allows(&ownerless));
    }

    /// ADR-138 §7.1 / §10-2: one host opening two topics in the same group
    /// produces two runs with the *same* initiator, so ownership cannot tell
    /// them apart — only the topic stamp can. Listing for one topic must not
    /// show the other's run, nor an untopiced run of the same chat.
    #[test]
    fn a_topic_listing_shows_only_its_own_topics_runs() {
        const HOST: &str = "agent-host";
        let topiced = |id: &str, root: &str| {
            let mut m = meta(id, id, "2026-10-21T10:00:00+00:00", Some(CHAT), Some(HOST));
            m.panel_root = Some(root.to_string());
            m
        };
        let one = topiced("run-1", "root-1");
        let two = topiced("run-2", "root-2");
        let plain = meta("plain", "Plain", "2026-10-21T10:00:00+00:00", Some(CHAT), Some(HOST));

        let mut listing = rule(CandidateSurface::Group, &[]);
        listing.owner_user_id = Some(HOST.to_string());
        // No topic in the query: the pre-ADR listing, unchanged.
        assert!(listing.allows(&one) && listing.allows(&two) && listing.allows(&plain));

        listing.panel_root = Some("root-1".to_string());
        assert!(listing.allows(&one));
        assert!(!listing.allows(&two));
        assert!(!listing.allows(&plain));
    }
}
