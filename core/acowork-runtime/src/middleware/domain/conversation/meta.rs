//! Session id generation, SessionInfo, and session-meta / sqlite registries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use acowork_core::session_meta::{
    ConfigField, SessionAuthority, SessionMeta, SessionMetaStore, SessionVisibility,
};

/// Generate a new session ID.
///
/// Format: `{YYYYMMDD_HHMMSS}_{6-char short UUID}`
/// Example: `20260503_143022_a1b2c3`
pub fn generate_session_id() -> String {
    let now = chrono::Local::now();
    let timestamp = now.format("%Y%m%d_%H%M%S").to_string();
    let short_uuid = uuid::Uuid::new_v4().to_string();
    let short_uuid = &short_uuid[..6];
    format!("{}_{}", timestamp, short_uuid)
}

/// Information about a scanned session.
#[derive(Debug, Clone)]
pub struct SessionInfo {
    /// Session identifier
    pub session_id: String,
    /// ISO 8601 creation timestamp
    pub created_at: String,
    /// ISO 8601 timestamp of the most recent activity
    pub last_active_at: String,
    /// Number of messages in the session
    pub message_count: u32,
    /// Optional session title
    pub title: Option<String>,
    /// Whether the session metadata was recovered from a corrupted first line
    pub corrupted: bool,
    /// Per-session model selection (ADR-012), from JSONL metadata
    pub model: Option<String>,
    /// Per-session provider selection (ADR-012), from JSONL metadata
    pub provider: Option<String>,
    /// Per-session account selection (multi-account), from JSONL metadata
    pub account_id: Option<String>,
    /// Per-session workspace selection, from JSONL metadata
    pub workspace_id: Option<String>,
    /// ADR-076 §决策 4: read visibility (`None` = public). Surfaced so
    /// the client can render the share toggle without a second request.
    pub visibility: Option<SessionVisibility>,
    /// ADR-076 §决策 4: who initiated this session (account or agent
    /// instance UUID). The client renders the execution surface's identity
    /// from this — never from the logged-in user, which is who happens to be
    /// looking, not who started the work.
    pub initiator: Option<String>,
    /// ADR-076 §决策 4: whether the caller may modify this session —
    /// the same `is_writable_by` the write handlers enforce.
    ///
    /// Deliberately *not* named `owned_by_me`: a `local`-mode caller may
    /// write a session it did not initiate, so an ownership flag would make
    /// the UI disable controls that actually work. Clients need this to
    /// disable the workspace / model / title inputs up front instead of
    /// firing a request that 404s (and to open a foreign session read-only).
    pub can_write: bool,
    /// Plan D1: the caller's **tier** over this session, the same ladder the
    /// write handlers enforce. `can_write` is its `may_turn()` shorthand; this
    /// is the value a surface needs to know whether the model picker should be
    /// enabled while the workspace picker stays dead — the difference between
    /// "read-only" and "an intervener who may rescue a stalled run".
    pub authority: SessionAuthority,
    /// Plan D1: the config fields this caller may write, in
    /// [`ConfigField::ALL`] order. Sent rather than derived client-side so a
    /// new field cannot leave a surface offering a write the server refuses.
    pub config_fields: Vec<ConfigField>,
}

// ── Session Index (fast O(1) lookup) ───────────────────────────────────────
//
// ADR-024: the index.json + SessionIndexEntry + SessionIndex system has
// been superseded by the session-meta store (ADR-082 §4 step 3: SQLite).
// Use `scan_sessions_from_meta()` for listing and `read_session_meta()` for
// single-session lookup.

// ── Per-session meta I/O (ADR-024, ADR-082 §4 step 3) ─────────────────────
//
// Session meta lives in the workspace's `memory/private.sqlite` (`sessions` /
// `fts_sessions`) — there is no JSON backend. The free functions below are thin
// wrappers over the SQLite store.

/// Session-meta stores keyed by the `.sqlite` file they serve.
///
/// [`install_session_meta_backend`] seeds the entry for the running workspace
/// with the store `AgentCore` already opened, so session meta shares the memory
/// connection. A directory with no entry — a test, or a call that lands before
/// the memory backend is up — opens its own, see [`session_meta_store`].
static SESSION_META_STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<dyn SessionMetaStore>>>> =
    OnceLock::new();

fn session_meta_registry() -> &'static Mutex<HashMap<PathBuf, Arc<dyn SessionMetaStore>>> {
    SESSION_META_STORES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Raw SQLite handles keyed by the `.sqlite` file they serve.
///
/// Sidecar stores that need the connection itself (the working-time ledger)
/// take it from here instead of opening a second `Connection` on the same
/// file: one workspace = one connection, which is what ADR-082 §4 relies on
/// for lock behaviour, not just style.
static SESSION_SQLITE_STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<acowork_sqlite::SqliteStore>>>> =
    OnceLock::new();

fn session_sqlite_registry() -> &'static Mutex<HashMap<PathBuf, Arc<acowork_sqlite::SqliteStore>>> {
    SESSION_SQLITE_STORES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Publish the connection `AgentCore` already opened for this workspace.
///
/// Called next to [`install_session_meta_backend`] with the same
/// `Arc<SqliteStore>`, so memory, session meta, the conversation index and
/// the working-time ledger all read and write through ONE connection.
pub fn install_session_sqlite_backend(
    conversations_dir: &Path,
    store: Arc<acowork_sqlite::SqliteStore>,
) {
    session_sqlite_registry()
        .lock()
        .unwrap()
        .insert(session_meta_db_path(conversations_dir), store);
}

/// The `private.sqlite` of the workspace owning `conversations_dir`.
///
/// A registered handle wins (production: the memory-shared connection).
/// Otherwise the file is opened dim-agnostic and cached — the same rule as
/// [`session_meta_store`], for the same reason: a caller can land here before
/// the memory backend is up.
pub(crate) fn session_sqlite_store(
    conversations_dir: &Path,
) -> std::io::Result<Arc<acowork_sqlite::SqliteStore>> {
    let db_path = session_meta_db_path(conversations_dir);
    // Lock held across the open — same race as [`session_meta_store`].
    let mut registry = session_sqlite_registry().lock().unwrap();
    if let Some(store) = registry.get(&db_path) {
        return Ok(store.clone());
    }
    let db = Arc::new(
        acowork_sqlite::SqliteStore::open_dim_agnostic(&db_path).map_err(|e| {
            std::io::Error::other(format!("open sqlite store {}: {e}", db_path.display()))
        })?,
    );
    registry.insert(db_path, db.clone());
    Ok(db)
}

/// The working-time ledger for `conversations_dir`.
pub(crate) fn working_time_store(
    conversations_dir: &Path,
) -> std::io::Result<acowork_sqlite::SqliteWorkingTimeStore> {
    Ok(acowork_sqlite::SqliteWorkingTimeStore::new(
        session_sqlite_store(conversations_dir)?,
    ))
}

/// `private.sqlite` for the workspace owning `conversations_dir`
/// (`…/conversations` -> `…/memory/private.sqlite`).
pub(super) fn session_meta_db_path(conversations_dir: &Path) -> PathBuf {
    let workspace = conversations_dir.parent().unwrap_or(conversations_dir);
    // Caller contract: the *workspace's* conversations dir. Hand in a doubled
    // path (`…/conversations/conversations`, what `POST /sessions/{sid}/open`
    // used to do) and the store lands *inside* the log dir as
    // `…/conversations/memory/private.sqlite` — a second, empty DB.
    debug_assert!(
        !workspace.ends_with("conversations"),
        "session-meta store must not live inside the conversations dir: {}",
        workspace.join("memory").join("private.sqlite").display()
    );
    workspace.join("memory").join("private.sqlite")
}

/// Install the session-meta backend for a workspace (ADR-082 §4 step 3).
///
/// Called once at startup with the same `Arc<SqliteStore>` the memory backend
/// uses, so both share one connection. A re-install for the same workspace
/// replaces the entry.
pub fn install_session_meta_backend(
    conversations_dir: &Path,
    store: Arc<dyn SessionMetaStore>,
) {
    session_meta_registry()
        .lock()
        .unwrap()
        .insert(session_meta_db_path(conversations_dir), store);
}

/// The session-meta store for `conversations_dir`. Always SQLite.
///
/// A registered store wins (production: the memory-shared connection).
/// Otherwise the workspace's `private.sqlite` is opened on demand — dim-agnostic
/// so a later memory-backend open still gets to record the real embedding
/// dimension, see `SqliteStore::open_dim_agnostic`. `find_latest_session` runs
/// before the memory backend is up, so the open has to live here rather than
/// only in [`install_session_meta_backend`].
pub(crate) fn session_meta_store(conversations_dir: &Path) -> std::io::Result<Arc<dyn SessionMetaStore>> {
    let db_path = session_meta_db_path(conversations_dir);
    // The registry lock is held ACROSS the open, not just around the two map
    // operations: `open_dim_agnostic` runs the schema migrations, so two
    // threads that both miss the registry open the same `private.sqlite` and
    // both migrate a fresh file — the loser reports `database is locked` or
    // `duplicate column name: version`. Measured on a fresh workspace: a
    // session scan on the blocking pool racing the first HTTP read.
    // ponytail: process-local serialization only. Two PROCESSES opening one
    // workspace would still race the migrations — that needs a busy_timeout +
    // a migration lock in `acowork-sqlite`, which no current caller requires
    // (one Runtime owns a bot's work_dir).
    let mut registry = session_meta_registry().lock().unwrap();
    if let Some(store) = registry.get(&db_path) {
        return Ok(store.clone());
    }
    let db = acowork_sqlite::SqliteStore::open_dim_agnostic(&db_path).map_err(|e| {
        std::io::Error::other(format!("open session-meta store {}: {e}", db_path.display()))
    })?;
    let store: Arc<dyn SessionMetaStore> =
        Arc::new(acowork_sqlite::SqliteSessionMetaStore::new(Arc::new(db)));

    registry.insert(db_path, store.clone());
    Ok(store)
}

/// Legacy free-function form of `SessionMetaStore::upsert`.
pub fn write_session_meta(conversations_dir: &Path, meta: &SessionMeta) -> std::io::Result<()> {
    session_meta_store(conversations_dir)?
        .upsert(meta)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// Legacy free-function form of `SessionMetaStore::get`.
pub fn read_session_meta(
    conversations_dir: &Path,
    session_id: &str,
) -> std::io::Result<SessionMeta> {
    match session_meta_store(conversations_dir)?.get(session_id) {
        Ok(Some(meta)) => Ok(meta),
        Ok(None) => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("session {session_id} not found"),
        )),
        Err(e) => Err(std::io::Error::other(e.to_string())),
    }
}

/// Read session meta from the agent tree: primary `conversations/`, then
/// ADR-135 child hosts under `subagents/<name>/workspace/conversations/`.
///
/// Chat-host UUIDs are not written into the parent's meta store; without this
/// fallback `GET /sessions/{hostSid}` 404s in `authorize_read` before shared
/// `session_snapshots` (and Desktop `fetchSessionState`) can serve usage.
pub fn read_session_meta_in_agent_tree(
    work_dir: &Path,
    session_id: &str,
) -> std::io::Result<SessionMeta> {
    let primary = work_dir.join("conversations");
    match read_session_meta(&primary, session_id) {
        Ok(meta) => Ok(meta),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(meta) = read_session_meta_under_subagents(work_dir, session_id) {
                return Ok(meta);
            }
            Err(e)
        }
        Err(e) => Err(e),
    }
}

fn read_session_meta_under_subagents(work_dir: &Path, session_id: &str) -> Option<SessionMeta> {
    let root = work_dir.join("subagents");
    let entries = std::fs::read_dir(&root).ok()?;
    for ent in entries.flatten() {
        let ft = ent.file_type().ok()?;
        if !ft.is_dir() {
            continue;
        }
        let conv = ent.path().join("workspace").join("conversations");
        if let Ok(meta) = read_session_meta(&conv, session_id) {
            return Some(meta);
        }
    }
    None
}

/// `true` when the session-meta store holds a row for `session_id`.
///
/// Unlike [`read_session_meta`] this keeps "absent" (`Ok(None)`) distinct from
/// a backend error, which is exactly what the session lifecycle state machine
/// needs. A missing database, or one without the row, both read as absent.
pub fn session_meta_exists(conversations_dir: &Path, session_id: &str) -> bool {
    session_meta_store(conversations_dir)
        .ok()
        .is_some_and(|store| matches!(store.get(session_id), Ok(Some(_))))
}

/// Legacy free-function form of `SessionMetaStore::delete`.
pub fn delete_session_meta(conversations_dir: &Path, session_id: &str) -> std::io::Result<()> {
    session_meta_store(conversations_dir)?
        .delete(session_id)
        .map_err(|e| std::io::Error::other(e.to_string()))
}

/// Legacy free-function form of `SessionMetaStore::list_recent`,
/// preserving the `(session_id, SessionMeta)` tuple shape every caller
/// already destructures.
pub fn scan_sessions_from_meta(conversations_dir: &Path) -> Vec<(String, SessionMeta)> {
    let store = match session_meta_store(conversations_dir) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!(error = %e, "scan_sessions_from_meta: store unavailable");
            return Vec::new();
        }
    };
    match store.list_recent(usize::MAX) {
        Ok(rows) => rows.into_iter().map(|m| (m.session_id.clone(), m)).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "scan_sessions_from_meta: store failed");
            Vec::new()
        }
    }
}

/// Prune excess sessions when **an owner's** session count exceeds
/// `max_sessions`.
///
/// ADR-076 §决策 4: the cap is per **owner**, not per agent.  Before the
/// account system existed one agent had exactly one user, so the two were
/// the same thing; now that an agent's history is shared, a global cap
/// would let one account's activity archive another account's history.
///
/// Sessions are ordered by `last_active_at` (oldest first) and archived
/// until each owner's bucket is within the limit.  Ownerless sessions
/// (`initiator == None` — pre-ADR-076 data and every session in `local`
/// mode) form a single bucket and keep the pre-existing semantics.
///
/// Returns the number of sessions pruned.
///
/// # Safety
///
/// This function only looks at the session-meta store; it does NOT interact
/// with `SessionManager`.  By design it can only prune sessions that have been
/// evicted from memory (idle timeout), because active sessions constantly
/// update their `last_active_at` and will never be the oldest.
pub(crate) fn prune_excess_sessions(conversations_dir: &Path, max_sessions: usize) -> usize {
    if max_sessions == 0 {
        return 0;
    }

    // The meta backend tells us which sessions to delete; this function
    // owns the matching JSONL archival. The trait returns the deleted
    // ids newest-first, but we want oldest-first because that's the
    // historical order the old code pruned in.
    let store = match session_meta_store(conversations_dir) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!(error = %e, "prune_excess_sessions: store unavailable");
            return 0;
        }
    };
    let victims = match store.prune_to(max_sessions) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(error = %e, "prune_excess_sessions: store failed");
            return 0;
        }
    };
    if victims.is_empty() {
        return 0;
    }

    // `prune_to` returns victims oldest-first, so we
    // can archive the JSONL files in order without an extra sort.
    let mut pruned = 0usize;
    for session_id in victims.iter() {
        let jsonl_path = conversations_dir.join(format!("{session_id}.jsonl"));
        let archive_path = conversations_dir.join(format!("{session_id}.jsonl.archive"));

        // ADR-024: archive the JSONL file (rename) instead of deleting.
        match std::fs::rename(&jsonl_path, &archive_path) {
            Ok(()) => {
                tracing::debug!(
                    session_id = %session_id,
                    archive = %archive_path.display(),
                    "Archived excess session JSONL"
                );
                pruned += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // JSONL already gone — still count as pruned.
                pruned += 1;
            }
            Err(e) => {
                tracing::warn!(
                    session_id = %session_id,
                    path = %jsonl_path.display(),
                    error = %e,
                    "Failed to archive JSONL file during session pruning"
                );
                continue;
            }
        }

        // ADR-106 D4: the round side table travels with the transcript it
        // indexes, so an archived session keeps both halves together and no
        // orphaned side table is left naming a session the list no longer has.
        // Best-effort: a session older than ADR-106 has no such file, and its
        // rounds are re-derivable from the archived transcript anyway.
        let rounds_path = crate::middleware::domain::conversation::rounds::rounds_path(conversations_dir, session_id);
        match std::fs::rename(&rounds_path, format!("{}.archive", rounds_path.display())) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(
                    session_id = %session_id,
                    path = %rounds_path.display(),
                    error = %e,
                    "Failed to archive round side table during session pruning"
                );
            }
        }
    }

    if pruned > 0 {
        tracing::info!(pruned, "Archived excess sessions");
    }

    pruned
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Concurrent FIRST opens of one fresh workspace must yield one store.
    ///
    /// The registry lookup used to be a check-then-open: two callers that both
    /// missed opened the same `private.sqlite` and both ran the schema
    /// migrations on it, and the loser either hung on the write lock
    /// (`database is locked`) or re-added a column (`duplicate column name`).
    /// Seen in the wild as a ~50% flaky `GET /sessions/token-stats` 500: the
    /// session scan on the blocking pool races the first HTTP read.
    #[test]
    fn concurrent_first_opens_share_one_store() {
        let dir = std::env::temp_dir().join(format!("acowork-test-meta-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let conversations = dir.join("conversations");
        std::fs::create_dir_all(&conversations).unwrap();

        let handles: Vec<_> = (0..4)
            .map(|_| {
                let conversations = conversations.clone();
                std::thread::spawn(move || {
                    session_meta_store(&conversations)
                        .expect("every opener must succeed")
                        .as_ref() as *const dyn SessionMetaStore as *const () as usize
                })
            })
            .collect();
        let stores: Vec<usize> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        assert!(stores.iter().all(|s| *s == stores[0]), "one workspace, one store");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-135: chat-host meta lives under subagents/chat/workspace/conversations,
    /// not the parent's conversations/. Cold-load must find it there.
    #[test]
    fn read_session_meta_in_agent_tree_finds_chat_host() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-test-meta-subagent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let chat_conv = dir
            .join("subagents")
            .join("chat")
            .join("workspace")
            .join("conversations");
        std::fs::create_dir_all(&chat_conv).unwrap();
        std::fs::create_dir_all(dir.join("conversations")).unwrap();

        let meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: "host-sid-1".into(),
            agent_id: "a".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            initiator: None,
            visibility: None,
            chat_session_id: None,
            panel_root: None,
            title: None,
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
            message_count: 0,
            last_active_at: "2026-01-01T00:00:00Z".into(),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
            model_usage: None,
            title_source: None,
        };
        write_session_meta(&chat_conv, &meta).unwrap();

        assert!(
            read_session_meta(&dir.join("conversations"), "host-sid-1").is_err(),
            "must not be in the parent store"
        );
        let found = read_session_meta_in_agent_tree(&dir, "host-sid-1").expect("child meta");
        assert_eq!(found.session_id, "host-sid-1");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
