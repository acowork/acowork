//! Context-branch tools: `context_archive`, `context_index`, `context_recall`
//! (ADR-129 §4).
//!
//! Three tools and no fourth: archive what is done, page through the catalog,
//! pull one detail back. The model's archive arguments **are** the artifact (no
//! side call summarises anything), it never picks a cut (there is none to pick —
//! the whole live trunk is the span) and it never deletes anything (the index
//! only grows, and the log is never touched).
//!
//! ## Why a per-session host snapshot
//!
//! A tool instance is shared by every session of the agent (`AgentCore.all_tools`
//! is an `Arc`), so nothing session-scoped may live on it. The loop parks a
//! [`BranchHost`] per session at every tool round — provider, model, language,
//! window size, recall ledger — and the tools read it through the registry.
//! Same shape as [`crate::tools::subagent`], same reason.
//!
//! ## Why the tools do not touch the live trunk
//!
//! The disk side of an archive (branch files + index row) is entirely a file
//! transaction and the tool owns it. Switching the *live* trunk — appending the
//! projection anchor and reloading `HistoryManager` — needs the conversation
//! writer and the loop's message list, which a tool cannot hold. So the tool
//! parks a [`PendingCommit`] and the loop drains it immediately after the tool
//! round: the window slides between rounds, never in the middle of one.

pub mod tools;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::branch::recall::RecallBudget;

/// `context_archive` — compress the finished part of the conversation into a branch.
pub const TOOL_ARCHIVE: &str = "context_archive";
/// `context_index` — page through the branch catalog.
pub const TOOL_INDEX: &str = "context_index";
/// `context_recall` — read one branch's detail back.
pub const TOOL_RECALL: &str = "context_recall";

/// The tools a subagent may never be handed (design §8: a job does not archive
/// its host) — see [`crate::tools::subagent::FORBIDDEN_TOOL_NAMES`] for the rest.
pub const BRANCH_TOOL_NAMES: [&str; 3] = [TOOL_ARCHIVE, TOOL_INDEX, TOOL_RECALL];

/// Default paging step of `context_index` (design §7.2).
pub const INDEX_PAGE_LIMIT: usize = 20;
/// Hard ceiling on one page.
pub const INDEX_PAGE_MAX: usize = 100;
/// Pages one turn may read (the second guard against catalog browsing).
pub const INDEX_PAGES_PER_TURN: u32 = 2;

/// Everything a branch tool needs from the session it is called in.
///
/// Notably **not** here: a provider or a model. Archiving makes no model call,
/// so a tool holding one would be a temptation, not a capability.
pub struct BranchHost {
    /// `{work_dir}/conversations` — where the session's branch store lives.
    pub conversations_dir: PathBuf,
    pub session_id: String,
    /// The in-memory trunk, one JSON line per message, refreshed once per tool
    /// round by the loop. This is the archive span: it is the same context the
    /// model is looking at, and re-reading the log for it would be O(session)
    /// for data already in hand.
    pub trunk: Arc<Mutex<Vec<String>>>,
    /// `index_window_size` for the projection.
    pub window: usize,
    /// Recall ledger (per-turn count + cumulative tokens).
    pub budget: Arc<Mutex<RecallBudget>>,
    /// Catalog pages read this turn.
    pub pages: Arc<Mutex<u32>>,
    /// The session's branch catalog, in memory: read once when the session
    /// loads, refreshed when an archive commits. `index.jsonl` is append-only
    /// and only an archive writes it, so parsing it per request (or per turn)
    /// was pure waste — every reader below goes through this instead.
    pub index: Arc<Mutex<Vec<crate::branch::layout::BranchIndexEntry>>>,
}

/// A snapshot of the session's catalog. Cloned rather than borrowed so a caller
/// never holds the lock while it renders or awaits.
pub fn catalog(host: &BranchHost) -> Vec<crate::branch::layout::BranchIndexEntry> {
    host.index.lock().map(|v| v.clone()).unwrap_or_default()
}

/// A finished subagent job, as the transcript needs it (ADR-129 §6).
///
/// Three things travel together: the one trunk line, the branch id, and the
/// contract's bubbles. The chat card is rendered from this — the id is what makes
/// the card expandable through `GET /branches/{id}`, so a reader never re-parses
/// the notice body to find out what happened.
#[derive(Debug, Clone, PartialEq)]
pub struct JobNotice {
    pub text: String,
    pub branch_id: String,
    pub goal: String,
    pub conclusion: String,
}

/// An archive that already committed its files and now needs the live trunk to
/// move. Drained by the loop right after the tool round.
#[derive(Debug, Clone)]
pub struct PendingCommit {
    pub branch: String,
    pub keep_from_offset: u64,
    pub projection: String,
}

/// Per-session host snapshots + the commit queue.
#[derive(Default)]
pub struct ContextBranchRegistry {
    hosts: Mutex<HashMap<String, Arc<BranchHost>>>,
    commits: Mutex<HashMap<String, Vec<PendingCommit>>>,
}

impl std::fmt::Debug for ContextBranchRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContextBranchRegistry").finish()
    }
}

impl ContextBranchRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Park this round's snapshot. The recall ledger is carried over from the
    /// previous registration: it is per **session**, not per tool round, and a
    /// fresh one every round would make `hard 80K` unreachable.
    pub fn register_host(&self, session_id: &str, host: BranchHost) {
        let Ok(mut hosts) = self.hosts.lock() else {
            return;
        };
        let host = match hosts.get(session_id) {
            Some(previous) => Arc::new(BranchHost {
                budget: Arc::clone(&previous.budget),
                pages: Arc::clone(&previous.pages),
                // The catalog outlives a host rebuild: it changes only when an
                // archive commits, and that path updates it in place.
                index: Arc::clone(&previous.index),
                ..host
            }),
            None => Arc::new(host),
        };
        hosts.insert(session_id.to_string(), host);
    }

    /// The snapshot for `session_id`, if the loop has published one.
    pub fn host(&self, session_id: &str) -> Option<Arc<BranchHost>> {
        self.hosts.lock().ok()?.get(session_id).cloned()
    }

    /// Drop a session's snapshot (session closed / evicted).
    pub fn forget_session(&self, session_id: &str) {
        if let Ok(mut hosts) = self.hosts.lock() {
            hosts.remove(session_id);
        }
        if let Ok(mut commits) = self.commits.lock() {
            commits.remove(session_id);
        }
    }

    /// Queue a committed archive for the loop to apply to the live trunk.
    pub fn push_commit(&self, session_id: &str, commit: PendingCommit) {
        if let Ok(mut commits) = self.commits.lock() {
            commits
                .entry(session_id.to_string())
                .or_default()
                .push(commit);
        }
    }

    /// Take every queued commit for `session_id`.
    pub fn take_commits(&self, session_id: &str) -> Vec<PendingCommit> {
        self.commits
            .lock()
            .ok()
            .and_then(|mut c| c.remove(session_id))
            .unwrap_or_default()
    }
}

/// A new turn starts: clear the per-turn allowances (the cumulative totals
/// stay, which is the whole point of having both).
pub fn begin_turn(host: &BranchHost) {
    if let Ok(mut budget) = host.budget.lock() {
        budget.begin_turn();
    }
    if let Ok(mut pages) = host.pages.lock() {
        *pages = 0;
    }
}