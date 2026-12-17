//! Projection and streaming reads over conversation JSONL logs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::Serialize;

use crate::model::error::Result;

use acowork_core::session_meta::{SessionCapabilities, SessionMeta, SessionScope};

use super::entry::{
    transcript_row_of, ConversationEntry, TranscriptRow, ENTRY_KIND_EXPLORE_STUB,
};
use super::log_index::{
    log_index_for, physical_line_count, read_log_span_text, reconcile_log,
};
use super::meta::{scan_sessions_from_meta, session_meta_store, SessionInfo};

/// Paginated message result.
///
/// ADR-050: Pagination uses a **forward** (oldest-end) `offset` model —
///
/// - `offset = 0`  → the **oldest** `limit` raw entries (i.e. entries `[0, limit)`).
/// - `offset = K`  → the `limit` raw entries starting at index K
///   (i.e. entries `[K, K+limit)`, clamped to `total`).
///
/// To scroll **older** (toward smaller offsets / older messages):
///   `next_offset = max(0, offset - returned_limit)`.
/// To scroll **newer** (toward the bottom of the conversation):
///   `next_offset = offset + returned_limit`.
/// The cache window has reached the **newest** message when
/// `offset + limit >= total`.  See ADR-050 §3.2.
#[derive(Debug, Clone)]
pub struct PaginatedMessages {
    /// Messages in the current page, in chronological order
    /// (oldest → newest within the page).
    pub messages: Vec<ConversationEntry>,
    /// Echo of the requested offset (forward semantics: 0 = oldest entry).
    pub offset: u64,
    /// Number of messages actually returned (≤ requested limit).
    pub limit: u32,
    /// Total number of message entries in the session JSONL
    /// (metadata header lines are not counted).
    pub total: u64,
}

// ── ADR-021: StreamingStateMap types ───────────────────────────────────────

/// ADR-022 §12: a reasoning segment the provider interleaved into an OPEN
/// assistant message (a `reasoning_content` delta arriving mid-reply).
///
/// Its lifetime is exactly the streaming line it was interleaved into: it
/// is born when the first such delta lands on an open assistant line and
/// dies with that line — persisted as one `thought` record when the line
/// flushes, or discarded when the line is removed (Path 2, where
/// `persist_think_to_conversation` already owns the full reasoning). Living
/// on the line makes "flush drains it / remove drops it" structural rather
/// than a convention every call site must remember.
#[derive(Debug, Clone)]
pub struct ThoughtSegment {
    /// Concatenation of every interleaved reasoning delta (arrival order).
    pub content: String,
    /// Epoch ms of the first delta (→ thought metadata `startTime`).
    pub start_ms: i64,
    /// Epoch ms of the most recent delta (→ thought metadata `endTime`).
    pub end_ms: i64,
}

/// An incomplete line: a message currently being streamed by the LLM
/// but not yet flushed to the JSONL file.
///
/// The frontend reads this via `read_messages_since()` to get the
/// in-progress content without waiting for a natural flush boundary.
#[derive(Debug, Clone)]
pub struct StreamingLine {
    /// The line number this will become in JSONL (0-based; 0 = metadata).
    pub line_number: usize,
    /// Role: "assistant" | "thought".
    pub role: String,
    /// ADR-035 M2: stable message id assigned at streaming line creation.
    /// Carried by every `stream_delta` push and the final `record_complete`
    /// event so the frontend can match the active buffer to the finalized
    /// record. Also written to JSONL via `append_message_with_id` so the
    /// persisted entry shares the same id.
    pub message_id: String,
    /// Current accumulated content (grows with each Delta).
    pub accumulated_content: String,
    /// ISO 8601 timestamp when streaming started.
    pub started_at: String,
    /// Unix epoch milliseconds when streaming started (for timing metadata
    /// in metadata: {startTime, endTime} written to JSONL on flush).
    pub started_at_ms: i64,
    /// ADR-022 §12: reasoning interleaved into this line mid-reply, if any.
    /// Only ever `Some` on an `assistant` line. Drained by
    /// `flush_streaming_line` (persisted as a `thought` record after the
    /// line's own record) and dropped by `remove_streaming_line`.
    pub interleaved: Option<ThoughtSegment>,
}

/// Delta portion of a streaming line returned to the frontend.
///
/// Only carries the *new* content since `char_offset`, not the full
/// accumulated content. This keeps poll responses small.
#[derive(Debug, Clone, Serialize)]
pub struct StreamingLineDelta {
    /// The line number this streaming line will become in JSONL.
    pub line: usize,
    /// Role: "assistant" | "thought".
    pub role: String,
    /// Only the new content since the requested `char_offset`.
    pub content: String,
    /// Current total character length of the accumulated content.
    /// The frontend uses this as the next `line_char_offset`.
    pub char_offset: usize,
}

/// Result of `read_messages_since()`.
#[derive(Debug, Clone)]
pub struct ReadMessagesSinceResult {
    /// New complete lines from JSONL (after `line_number`).
    pub messages: Vec<ConversationEntry>,
    /// Incomplete streaming line delta, if one exists for this session.
    pub streaming: Option<StreamingLineDelta>,
    /// Total lines in the JSONL file (including metadata line 0).
    pub total_lines: usize,
}

// ── Backend-managed delivery cursor (ADR-025) ───────────────────────────

/// Per-session delivery cursor — the backend tracks how much data has been
/// delivered to the frontend.  The frontend never sends coordinates; it
/// simply polls with `incremental=true` and the backend uses this cursor
/// to determine what to return.
///
/// * `line_number` — number of complete JSONL lines already delivered.
/// * `char_offset` — number of characters already delivered from the
///   current in-progress streaming line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryCursor {
    pub line_number: usize,
    pub char_offset: usize,
}

/// Result of `read_messages_since_cursor()`.
#[derive(Debug, Clone)]
pub struct ReadMessagesSinceCursorResult {
    /// New complete lines from JSONL (batch-limited by `limit`).
    pub messages: Vec<ConversationEntry>,
    /// Incomplete streaming line delta, if one exists for this session.
    pub streaming: Option<StreamingLineDelta>,
    /// Total lines in the JSONL file.
    pub total_lines: usize,
    /// Whether more undelivered complete lines remain (batch catch-up signal).
    pub has_more: bool,
    /// The updated cursor after this read — caller should persist this.
    pub new_cursor: DeliveryCursor,
}

/// Shared map from SessionId to the current incomplete streaming line.
///
/// Written by AgentLoop on each Delta, read by the HTTP handler on poll.
/// Wrapped in `Arc<RwLock>` for concurrent access across tokio tasks.
pub type StreamingStateMap = Arc<RwLock<HashMap<String, StreamingLine>>>;

/// Find the most recently active session.
///
/// ADR-082 §4 step 3: reads the session-meta store (SQLite).
///
/// Deliberately unscoped (ADR-076 §决策 4): this feeds the runtime's
/// per-agent "resume my latest conversation" cache, written at startup before
/// any caller exists. Scope-enforcing here would be wrong for that caller —
/// cold start has no user. The HTTP surface that exposes the cache
/// (`GET /sessions/latest`) is where ownership is checked: it answers 404
/// rather than hand a caller a session id it may not read. The filtered
/// listing lives in [`scan_sessions_async`].
pub fn find_latest_session(conversations_dir: &Path) -> Option<String> {
    session_meta_store(conversations_dir)
        .ok()?
        .find_latest()
        .ok()
        .flatten()
        .map(|m| m.session_id)
}

/// Asynchronously scan all sessions from the session-meta store.
///
/// Returns a paginated list of `SessionInfo` sorted by `last_active_at`
/// descending (newest first). ADR-082 §4 step 3: the store is SQLite.
///
/// ADR-076 §决策 4: `scope` is applied *before* pagination (see
/// [`build_session_page`]), so the page slice, `total`, and the token totals
/// all describe only what the caller may read.
///
/// ADR-028: in addition to the page slice, the join handle now also
/// returns `(agent_total_input, agent_total_output, agent_total_cache_read,
/// agent_total_cache_write)` summed across every session on disk
/// (full-scan totals, not just the current page). The caller uses these
/// to bootstrap [`AgentCore`]'s in-process counters via atomic-max merge,
/// and to forward them to the Desktop App as a fallback data source for
/// the agent-total token display.
///
/// ADR-066: the third and fourth tuple elements carry prompt-cache
/// aggregates (Provider-reported).  Old v3 meta files without cache
/// fields contribute `0` to the running totals — same "宁可 miss 也不
/// 估计" policy used elsewhere.
// ADR-066: the four-element token tuple `(input, output, cache_read,
// cache_write)` was widened from the two-element version originally
// added in ADR-028.  Clippy's `type_complexity` lint still flags the
// full return type of `scan_sessions_async` as borderline; the
// intentional escape hatch below preserves the function signature so
// callers can keep tuple-destructuring the result without a custom
// struct.
#[allow(clippy::type_complexity)]
pub fn scan_sessions_async(
    conversations_dir: PathBuf,
    page: Option<u32>,
    size: Option<u32>,
    scope: SessionScope,
) -> tokio::task::JoinHandle<(Vec<SessionInfo>, usize, (u64, u64, u64, u64))> {
    scan_sessions_async_filtered(conversations_dir, page, size, scope, None, None)
}

/// An extra pre-pagination predicate over the raw meta rows.
///
/// Carried as a boxed closure rather than a policy type because the storage
/// layer must not know what the policies are: which sessions a Chat surface may
/// address is [`crate::middleware::domain::agent::session::chat_candidates`]' rule, and the
/// ADR-076 read rule is `SessionMeta::is_readable_by`. Passing a callback keeps
/// one implementation of each and still lets the scan apply them in the one
/// order that makes pagination honest.
pub type MetaFilter = Box<dyn Fn(&SessionMeta) -> bool + Send + Sync + 'static>;

/// [`scan_sessions_async`] with an extra pre-pagination predicate on the
/// ADR-038 `Active` set (`None` = no such filter) and on a caller-supplied row
/// rule ([`MetaFilter`], also `None` = no such filter).
///
/// Kept as its own entry point instead of a fifth argument on
/// [`scan_sessions_async`] because "the sessions resident in the Runtime
/// right now" is a narrow query — the restore source of the desktop tab strip
/// and nothing else — while every other caller wants the ordinary history
/// list.
#[allow(clippy::type_complexity)]
pub fn scan_sessions_async_filtered(
    conversations_dir: PathBuf,
    page: Option<u32>,
    size: Option<u32>,
    scope: SessionScope,
    active_ids: Option<std::collections::HashSet<String>>,
    meta_filter: Option<MetaFilter>,
) -> tokio::task::JoinHandle<(Vec<SessionInfo>, usize, (u64, u64, u64, u64))> {
    tokio::task::spawn_blocking(move || {
        // ADR-082 §4 step 3: the rows come from the session-meta store
        // (SQLite). `scan_sessions_from_meta` is that store's full-scan form
        // and keeps the `(session_id, SessionMeta)` shape the page builder
        // already takes.
        //
        // The read filter and the slice both stay on this side of the store
        // boundary on purpose: `SessionMeta::is_readable_by` is the *single*
        // definition of the ADR-076 read rule. An equivalent SQL predicate
        // would be a second copy to keep in sync, and a drift between them is
        // a data leak, not a cosmetic bug.
        //
        // ponytail: full scan, then filter + slice in Rust. `total` and the
        // token aggregates are full-scan by contract anyway (ADR-028 /
        // ADR-066), so this is the O(n) the dashboard already pays. Ceiling:
        // every session row is materialised per list request (≈23 ms at 2000
        // rows). Upgrade path: push the predicate into SQL past ~10k sessions
        // per workspace — keeping `is_readable_by` as the reference
        // implementation the SQL would have to match.
        let rows = scan_sessions_from_meta(&conversations_dir);
        build_session_page(
            &rows,
            page,
            size,
            &scope,
            active_ids.as_ref(),
            meta_filter.as_deref(),
        )
    })
}

/// Slice one page out of an already-scanned row set, aggregating token
/// totals across every readable row.
///
/// Split out of [`scan_sessions_async`] so the body reads the same whether
/// the rows came fresh from disk or out of [`META_INDEX`].
///
/// `active_ids` is an optional *pre-pagination* filter: the ADR-038 `Active`
/// set, i.e. "loaded in the Runtime's in-memory session map". It runs after
/// the ADR-076 read filter and before the slice for the same reason that
/// filter does — `total` / `total_pages` must describe the rows the caller
/// asked for, or a client asking "which sessions are open?" would get short
/// pages and a page count pointing at rows it never asked about.
///
/// `meta_filter` is a second optional pre-pagination filter, placed for the
/// same reason (ADR-106 D7: the sessions one Chat is allowed to address). It
/// arrives as a callback so the rule stays owned by the layer that defines it
/// and this file keeps owning only the reading and the slicing.
#[allow(clippy::type_complexity)]
fn build_session_page(
    rows: &[(String, SessionMeta)],
    page: Option<u32>,
    size: Option<u32>,
    scope: &SessionScope,
    active_ids: Option<&std::collections::HashSet<String>>,
    meta_filter: Option<&(dyn Fn(&SessionMeta) -> bool + Send + Sync)>,
) -> (Vec<SessionInfo>, usize, (u64, u64, u64, u64)) {
    // ADR-076 §决策 4: drop sessions `scope` may not read *before*
    // paginating, so `total` / `total_pages` describe what the caller
    // can actually see. Filtering after the slice would hand back
    // short pages and a page count pointing at invisible rows.
    let readable: Vec<&(String, SessionMeta)> = rows
        .iter()
        .filter(|(_, meta)| meta.is_readable_by(scope))
        .collect();

    // ADR-028 / ADR-066: full-scan aggregate. Walk every meta file
    // (not just the current page) so a single scan can rebuild the
    // baseline even when `size` is small (e.g. title-only fetches).
    // `None` sessions and sessions with `prompt_tokens == 0`
    // (Provider fallback) are skipped on the input side; the output
    // side is always accumulated (matches
    // `ConversationSession::accumulate_llm_usage`).
    //
    // Cache totals sum directly — `accumulate_llm_usage` already
    // maintains the invariant that `total_cache_read` is only
    // incremented alongside `total_input`, so a session with
    // `total_input == 0` cannot have `total_cache_read > 0`.  We
    // do not need to re-check the zero-skip here.
    //
    // `total_cache_write` is always summed (Anthropic charges 1.25×
    // for `cache_creation_input_tokens` regardless of the regular
    // input count). Summed over `readable`, not `sessions`: the aggregate is
    // a whole-agent counter repair (cold-start), so an `active=true` listing
    // must not shrink it to the resident subset.
    let (agent_total_input, agent_total_output, agent_total_cache_read, agent_total_cache_write) =
        readable.iter().fold(
            (0u64, 0u64, 0u64, 0u64),
            |(acc_in, acc_out, acc_cr, acc_cw), (_, meta)| {
                let t = meta.tokens.as_ref();
                (
                    acc_in.saturating_add(t.map(|t| t.total_input).unwrap_or(0)),
                    acc_out.saturating_add(t.map(|t| t.total_output).unwrap_or(0)),
                    acc_cr.saturating_add(t.map(|t| t.total_cache_read).unwrap_or(0)),
                    acc_cw.saturating_add(t.map(|t| t.total_cache_write).unwrap_or(0)),
                )
            },
        );

    // ADR-106 D7: the caller's row rule (which sessions this Chat may address)
    // narrows the listed set but never `readable` itself — the agent-total
    // merge above is a whole-agent counter repair, so a Chat-scoped listing
    // must not shrink it, any more than an `active=true` listing may.
    let scoped: Vec<&(String, SessionMeta)> = match meta_filter {
        Some(keep) => readable
            .iter()
            .copied()
            .filter(|(_, meta)| keep(meta))
            .collect(),
        None => readable,
    };

    // ADR-038: `active=true` narrows the set to sessions resident in the
    // Runtime right now — same pre-pagination placement as the read filter,
    // so `total` / `total_pages` describe the resident set.
    let sessions: Vec<&(String, SessionMeta)> = match active_ids {
        Some(ids) => scoped
            .iter()
            .copied()
            .filter(|(sid, _)| ids.contains(sid))
            .collect(),
        None => scoped,
    };

    let total = sessions.len();
    let page = page.unwrap_or(1).max(1) as usize;
    let size = size.unwrap_or(20).max(1) as usize;
    let start = (page - 1) * size;
    let end = (start + size).min(total);

    let infos = sessions[start..end]
        .iter()
        .map(|(sid, meta)| {
            let authority = meta.authority_for(scope);
            SessionInfo {
                session_id: sid.clone(),
                created_at: meta.created_at.clone(),
                last_active_at: meta.last_active_at.clone(),
                message_count: meta.message_count as u32,
                title: meta.title.clone(),
                corrupted: meta.corrupted,
                model: meta.model.clone(),
                provider: meta.provider.clone(),
                account_id: meta.account_id.clone(),
                workspace_id: meta.workspace_id.clone(),
                visibility: meta.visibility,
                initiator: meta.initiator.clone(),
                can_write: authority.may_turn(),
                authority,
                config_fields: SessionCapabilities::of(authority).config_fields,
            }
        })
        .collect();

    (
        infos,
        total,
        (
            agent_total_input,
            agent_total_output,
            agent_total_cache_read,
            agent_total_cache_write,
        ),
    )
}

/// Read messages from a JSONL file with offset-based pagination.
///
/// - `offset`: how many of the most recent raw entries to skip over.
///   `0` returns the latest `limit` entries; larger values return
///   older windows. The caller (frontend) moves this number back and
///   forth to scroll — there is **no `direction` parameter**, the
///   direction is encoded entirely in the offset arithmetic.
/// - `limit`: maximum number of **raw entries** to return. A raw entry
///   is one JSONL line (one thought / tool_call / tool_result /
///   user / assistant row). A single displayed "explore group" may
///   count as multiple raw entries depending on how many
///   thoughts/tool_calls/tool_results it contains.
///
/// # The unit is the RECORD; the coordinate is the row
///
/// The two are not the same thing, and the difference is where this reader's
/// discipline lives (t-01412679):
///
/// - A **record** is what a reader thinks in: one bubble, or one whole explore
///   run (the `groups=stub` projection turns a run into a single light row).
/// - A **raw coordinate** is how a record is addressed: `offset` / `limit` /
///   `total` count JSONL rows, so a log append never renumbers anything, and
///   `next_offset = offset + limit` keeps working across protocol hops.
///
/// The page is therefore a range of WHOLE RECORDS: the requested window is
/// expanded outward to record boundaries before a byte is read
/// ([`snap_to_record_boundaries`]), and the response echoes the span it actually
/// covers. Slicing at an arbitrary row and projecting afterwards — the earlier
/// design — cannot express a run that straddles the cut: it emitted half a run
/// as a stub plus the other half raw, and every consumer had to stitch the two
/// back together (one run painted as two chips, counts doubled or halved).
/// A partial record is now unrepresentable at the source.
///
/// Implementation: a per-path line index (see the "Log index" section) maps
/// the requested window to byte spans, and only those spans are read with
/// seek + positional reads. The index is reconciled incrementally — the one
/// full byte pass happens at first touch per session per process (open
/// calibration), never per request.
///
/// Returns messages in chronological order (oldest → newest within
/// the page).
pub fn read_messages_paginated(
    path: &Path,
    offset: u64,
    limit: u32,
    from_tail: bool,
) -> Result<PaginatedMessages> {
    // ADR-024: no metadata header line on new files; data lives in a
    // sidecar (see `<sid>.json`). A legacy v1 header line at line 0 is
    // classified (and stripped at open calibration) so it never enters
    // pagination; unlike the old reader we do NOT re-test every line for
    // the markers, so a data line whose content mentions `"version"` /
    // `"session_id"` now correctly counts toward `total`.
    //
    // ADR-050: pagination uses **forward** (oldest-end) offsets by default.
    //   `offset = 0`  → the OLDEST `limit` entries.
    //   `offset = K`  → entries `[K, K+limit)` clamped to `total`.
    //   `from_tail = true` → force the window to the LAST `limit` entries
    //     (overrides `offset`); used by the initial-load code path which
    //     doesn't know `total` yet.
    // The window arithmetic, the index reconciliation and the span read live
    // in ONE place (`read_messages_paginated_indexed`); this reader is its
    // coordinate-free projection. Two copies of that loop would be two places
    // for the index / corrupt-line discipline to drift (t-01412679 review).
    let page = read_messages_paginated_indexed(path, offset, limit, from_tail, PageUnit::Rows)?;
    Ok(PaginatedMessages {
        messages: page.messages.into_iter().map(|(_, entry)| entry).collect(),
        offset: page.offset,
        limit: page.limit,
        total: page.total,
    })
}

/// Resolve a pagination request into the concrete `[start, end)` data window.
///
/// Forward semantics (ADR-050):
///   `start = offset.min(total)`
///   `end   = (offset + limit).min(total)`
///
/// `from_tail` overrides: clamp `start` so `end` lands on the last `limit`
/// (or fewer) entries, and echo the offset the caller "should have asked
/// for". The single source of this arithmetic for every page reader.
pub(super) fn window_for(total: u64, offset: u64, limit: u32, from_tail: bool) -> (u64, u64, u64) {
    if from_tail {
        let tail_start = total.saturating_sub(limit as u64);
        (tail_start, tail_start, total)
    } else {
        let start = offset.min(total);
        let end = (offset + limit as u64).min(total);
        (offset, start, end)
    }
}

/// Expand a raw window outward until it neither begins nor ends inside an
/// explore run — the "a page is a sequence of records" rule.
///
/// A run is ONE record; a cut inside it would describe half a record in one
/// page and the other half in the next, and every consumer would have to stitch
/// the two back together (the reported "one run, two chips" bug). Snapping at
/// the source means the projection never has to guess: the window it receives
/// always contains whole runs.
///
/// Cost is O(run length) over the in-memory `record_continues` bitmap — no file
/// reads, no per-request rescan. A single run that swallows the whole window
/// collapses the page to that one record, which is small on the wire (one stub)
/// and therefore self-limiting.
///
/// The bitmap answers "does this row continue its neighbour's record?", not "is
/// this row a run member" — the two differ for an INVISIBLE row, which the reader
/// never sees and therefore must not cut at either (see [`TranscriptRow`]).
pub(super) fn snap_to_record_boundaries(continues: &[bool], start: u64, end: u64) -> (u64, u64) {
    // `continues` is an index over a file another process can rewrite, so a
    // disagreement about the row count is treated as "no such row" — the page
    // then keeps its requested edges instead of failing the whole read. The
    // length is still an invariant of a freshly reconciled index (see
    // `LogIndex::record_continues`), which is where a desync must be fixed.
    let pending = |i: u64| continues.get(i as usize).copied().unwrap_or(false);
    let total = continues.len() as u64;
    let mut s = start.min(total);
    let mut e = end.min(total);
    if s >= e {
        return (s, e);
    }
    while s > 0 && pending(s) && pending(s - 1) {
        s -= 1;
    }
    while e < total && pending(e - 1) && pending(e) {
        e += 1;
    }
    (s, e)
}

/// [`read_messages_paginated`] paired with each entry's **true data
/// coordinate**, for callers that must publish coordinates (explore stubs,
/// t-01412679).
///
/// Same window arithmetic as the plain reader (it is the single implementation
/// of it); same corrupt-line behavior. The pairing is why this exists at all:
/// a line that fails to parse is dropped from the page, so `messages[i]` does
/// NOT generally sit at `offset + i` — arithmetic on a compressed page would
/// make every stub after the first hole advertise the wrong range. See the note
/// on [`read_entries_indexed`].
/// What a page is a page OF (t-01412679).
///
/// The distinction is not cosmetic: it decides whether the window may be
/// widened to keep a record whole.
///
/// - [`PageUnit::Rows`] — a row window, verbatim. Used by the default (raw)
///   projection, whose contract is "`limit` rows, no more": callers may count
///   on `count <= limit`, and the frontend aligns raw windows to turn
///   boundaries itself.
/// - [`PageUnit::Records`] — a record window. A record is a bubble or a WHOLE
///   explore run, so a boundary that would cut a run is moved outward to the
///   run's edge and the response echoes the span it actually covers. Used by
///   the `groups=stub` projection, where the record is the unit the reader
///   thinks in (and the only shape in which a run can be described fully).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageUnit {
    /// Rows are the unit: the window is returned as asked.
    Rows,
    /// Records are the unit: the window is widened to run boundaries.
    Records,
}

pub struct IndexedMessagesPage {
    /// `(data_index, entry)` in ascending coordinate order.
    pub messages: Vec<(u64, ConversationEntry)>,
    /// Effective window start (the from-tail override echoes here).
    pub offset: u64,
    /// **Raw span width** of the window (`end - start`), never the number of
    /// rows that survived parsing. See [`MessagesResponse::limit`] (in
    /// `usecases::session_metadata`) for why the difference is load-bearing.
    pub limit: u32,
    pub total: u64,
}

impl IndexedMessagesPage {
    /// True when this window's far edge touches the end of the log — i.e. the
    /// page holds the newest rows, so its trailing run may still be growing.
    pub fn reaches_log_tail(&self) -> bool {
        self.offset + u64::from(self.limit) >= self.total
    }
}

pub fn read_messages_paginated_indexed(
    path: &Path,
    offset: u64,
    limit: u32,
    from_tail: bool,
    unit: PageUnit,
) -> Result<IndexedMessagesPage> {
    let file_len = std::fs::metadata(path)?.len();
    if file_len == 0 {
        return Ok(IndexedMessagesPage { messages: Vec::new(), offset, limit: 0, total: 0 });
    }

    let index = log_index_for(path);
    let mut idx = index.lock().unwrap();
    reconcile_log(path, &mut idx)?;
    let total = idx.total_data;
    if total == 0 {
        return Ok(IndexedMessagesPage { messages: Vec::new(), offset, limit: 0, total: 0 });
    }

    let (requested_offset, start_idx, end_idx) = window_for(total, offset, limit, from_tail);
    // A record page is a range of RECORDS: the caller's offset/limit are raw
    // coordinates, so they can fall inside a run, and the window is expanded to
    // the run's edges before anything is read or collapsed. The response echoes
    // the span it actually covers, so `next_offset = offset + limit` still lands
    // on a record start while a partial record becomes impossible to produce.
    // A row page is returned exactly as asked (see [`PageUnit`]).
    let (start_idx, end_idx, effective_offset) = match unit {
        PageUnit::Rows => (start_idx, end_idx, requested_offset),
        PageUnit::Records => {
            if idx.record_continues.len() as u64 != total {
                // Should be impossible: every site that assigns a coordinate
                // appends the row's classification in the same breath. Say so
                // loudly, because the consequence (a page that cuts runs) is
                // otherwise indistinguishable from a normal one.
                tracing::warn!(
                    total,
                    record_continues = idx.record_continues.len(),
                    "log index: record map out of sync with coordinates; page not snapped"
                );
            }
            let (s, e) = snap_to_record_boundaries(&idx.record_continues, start_idx, end_idx);
            (s, e, s)
        }
    };
    if start_idx >= end_idx {
        return Ok(IndexedMessagesPage {
            messages: Vec::new(),
            offset: effective_offset,
            limit: 0,
            total,
        });
    }

    let mut messages: Vec<(u64, ConversationEntry)> = Vec::new();
    let mut file = std::fs::File::open(path)?;
    for span in idx.spans.iter() {
        let Some(di) = span.data_index else { continue };
        if di < start_idx {
            continue;
        }
        if di >= end_idx {
            break;
        }
        let Some(text) = read_log_span_text(&mut file, span)? else {
            continue;
        };
        match serde_json::from_str::<ConversationEntry>(&text) {
            Ok(e) => messages.push((di, e)),
            Err(e) => tracing::warn!("Skipping invalid JSONL line: {}", e),
        }
    }
    drop(idx); // release the index before the (allocating) return path

    Ok(IndexedMessagesPage {
        messages,
        offset: effective_offset,
        limit: (end_idx - start_idx) as u32,
        total,
    })
}

// ── Turns (transcript navigation unit) ────────────────────────────────

/// One turn, in the SAME data coordinates `offset` / `limit` / `total` use.
///
/// A turn is one human message plus everything the agent did before the next
/// human message — the unit a reader navigates a transcript by, and the unit
/// `GET /sessions/{sid}/turns` paginates in. `end` is exclusive, so
/// `end - start` is the turn's raw row count (`message_count` on the wire).
///
/// Rows BEFORE the first `user` row are not lost: they belong to turn 0, which
/// then starts at coordinate 0 (a log may open with an assistant row or a
/// system banner, and the reader still needs a turn to point at).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnSpan {
    /// Position in the session's turn sequence (0 = oldest).
    pub index: u64,
    /// First raw row coordinate of the turn (inclusive).
    pub start: u64,
    /// One past the last raw row coordinate of the turn (exclusive).
    pub end: u64,
}

impl TurnSpan {
    /// Raw rows in this turn (`end - start`).
    pub fn message_count(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }
}

/// Does this entry OPEN a turn? A message a PERSON sent does; nothing else does.
///
/// The rule is on the log's own markers, not on `role` alone. The Runtime wakes
/// the model by appending a `user` row — a shell-job completion notice, a budget
/// warning — and tags it `metadata.name = "system"`, the same field
/// `agent::loop_session::count_output_budget_nudges` uses to tell an injection
/// from a genuine turn. Counting those rows as boundaries invented a phantom turn
/// between two real messages: one extra rail mark, and every position below it
/// off by one, which is exactly the reported "I clicked a user message and the
/// marker sits on the wrong exchange".
///
/// Kept server-side so the turn sequence has exactly one definition and does not
/// depend on which rows a client happens to have loaded.
pub fn starts_turn(entry: &ConversationEntry) -> bool {
    super::log_index::opens_turn_row(&entry.role, entry.metadata.as_ref())
}

/// Fold the per-row turn map into spans.
///
/// Pure: the bitmap in, the turn sequence out. Split out from the index read so
/// the boundary rule can be asserted without a file — including the cases the
/// file cannot easily produce on demand (no user row at all, an opening
/// assistant row, two user rows in a row).
pub fn turn_spans_from_flags(turn_starts: &[bool]) -> Vec<TurnSpan> {
    if turn_starts.is_empty() {
        return Vec::new();
    }
    let mut spans: Vec<TurnSpan> = Vec::new();
    // The first turn always opens at coordinate 0: a leading assistant row (or a
    // row written before user rows were classified) still has to belong to a
    // turn, or the transcript's oldest screen would be unreachable.
    spans.push(TurnSpan { index: 0, start: 0, end: 0 });
    for (i, starts) in turn_starts.iter().enumerate() {
        if *starts && i > 0 {
            if let Some(last) = spans.last_mut() {
                last.end = i as u64;
            }
            spans.push(TurnSpan { index: spans.len() as u64, start: i as u64, end: 0 });
        }
    }
    if let Some(last) = spans.last_mut() {
        last.end = turn_starts.len() as u64;
    }
    spans
}

/// The session's turn sequence, from the shared log index (no per-request file
/// pass: the map is built by the same scan that assigns the pagination
/// coordinates and is reconciled incrementally as the writer appends).
pub fn turn_spans(path: &Path) -> Result<Vec<TurnSpan>> {
    let index = log_index_for(path);
    let mut idx = index.lock().unwrap();
    reconcile_log(path, &mut idx)?;
    if idx.turn_starts.len() as u64 != idx.total_data {
        // A desync here is the same class of bug as the record map's: a writer
        // path that advanced the coordinates without the classification. The
        // consequence would be turns silently drifting off their rows, so say
        // it loudly and fall back to "every row is its own boundary-free turn".
        tracing::warn!(
            total = idx.total_data,
            turn_starts = idx.turn_starts.len(),
            "log index: turn map out of sync with coordinates"
        );
        return Ok(turn_spans_from_flags(&vec![false; idx.total_data as usize]));
    }
    Ok(turn_spans_from_flags(&idx.turn_starts))
}

/// Collapse contiguous explore runs in a page into lightweight stub rows
/// (`kind = ` [`ENTRY_KIND_EXPLORE_STUB`]), the `groups=stub` projection.
///
/// Pure function over an already-read window: no IO, no coordinate guessing.
/// `entries` are `(data_index, entry)` pairs in ascending order (as returned by
/// [`read_messages_paginated_indexed`]); a stub advertises the run's true
/// `[start, end)` in the same dimension `offset` / `limit` / `total` use, so the
/// caller's page arithmetic (`next_offset = offset + limit`, `isAtTail`, locate)
/// is untouched — only the rows in between got lighter.
///
/// Precondition, guaranteed by the reader: the window's edges are record
/// boundaries, so every run here is COMPLETE. A run cut by the page edge would
/// make this function emit a stub that describes only part of a run — the exact
/// shape that had the client fusing halves back together. The collapse never
/// has to grow its own "is this run whole?" guess, because the window cannot
/// deliver half of one.
///
/// `page_reaches_log_tail` (`IndexedMessagesPage::reaches_log_tail`) says the
/// window holds the NEWEST rows. The page's trailing run is then left RAW, for
/// two reasons that are both correctness, not cosmetics:
///
/// - **A pending authorization must stay visible.** The only place the Desktop
///   can render Allow/Deny is the explore block that owns the `tool_call` row,
///   paired by `tool_call_id`. A stub has no rows, so a `tool_call` folded into
///   one becomes an unanswerable request: an agent that is waiting for a
///   decision nobody can see. A tool awaiting its decision sits at the end of
///   the log by construction — i.e. exactly inside the trailing run.
/// - **The run may still grow.** Live rows keep arriving for an open run; a
///   stub frozen over rows 40-50 while rows 51+ stream in renders the same run
///   as two blocks AND duplicates content (the stub's fetch covers rows the
///   live tail already shows).
///
/// Once the run is finished (a bubble follows it), it is no longer trailing and
/// collapses on the next read — the cost is bounded to one run, on the newest
/// page only.
///
/// Stub contract (design §9.2):
/// - `id` / `ts` = the run's FIRST row, so the frontend's content-derived
///   `blockId` (`block-${items[0].id}`) is the same value in stub mode, raw
///   mode, and after the live tail finalizes — one cache key across paths.
/// - `role = "assistant"` keeps legacy readers (which switch on role) from
///   meeting an unknown role; `kind` is the discriminator, same pattern as
///   [`ENTRY_KIND_COMPACTION`].
/// - `metadata`: `start`, `end`, `raw_count`, `tools` (tool_call names in log
///   order, duplicates kept — presentation dedupe is a UI concern), and
///   `tools_truncated` once the list exceeds `EXPLORE_STUB_TOOLS_CAP`;
///   plus `steps`, the number of entries the block RENDERS (one per thought,
///   one per tool invocation) — distinct from `raw_count`, which is the
///   coordinate width. See the counter's own note.
///   Deliberately *no* `has_error`: the error flag on a tool_result row is a
///   content heuristic owned by the agent layer, and duplicating it here would
///   drift. The frontend derives it from the detail rows it fetches on expand.
pub fn collapse_explore_runs(
    entries: Vec<(u64, ConversationEntry)>,
    page_reaches_log_tail: bool,
) -> Vec<ConversationEntry> {
    /// Cap on the `tools` list a stub carries inline. A run this long already
    /// means a megabyte-class explore block; the header chip shows a handful
    /// of names regardless, and the detail fetch is unbounded by this cap.
    const EXPLORE_STUB_TOOLS_CAP: usize = 50;

    let mut out: Vec<ConversationEntry> = Vec::with_capacity(entries.len());
    // The run currently being accumulated, OWNED: a folded run is emitted
    // nowhere (that is the saving) and a plain row moves straight into `out`,
    // so the projection copies no entry — the page the reader just built is the
    // page we hand back, minus the rows that folded.
    let mut run: Vec<(u64, ConversationEntry)> = Vec::new();

    let flush = |run: &mut Vec<(u64, ConversationEntry)>,
                     out: &mut Vec<ConversationEntry>,
                     as_stub: bool| {
        if run.is_empty() {
            return;
        }
        if !as_stub {
            // Trailing run on the newest page: its rows go out untouched.
            out.extend(run.drain(..).map(|(_, entry)| entry));
            return;
        }
        let first_idx = run[0].0;
        let last_idx = run[run.len() - 1].0;
        let mut tools: Vec<&str> = Vec::new();
        let mut tools_truncated = false;
        // Rendered-entry count for this part of the run: one per thought, one
        // per tool invocation. A `tool_result` normally adds nothing — it
        // renders inside its call (that is how the frontend's
        // `buildPairedItems` pairs them), so counting raw rows here made the
        // chip read ~2× the truth for a tool-heavy run and drop by half the
        // moment the reader expanded it.
        //
        // The exception is an ORPHAN result: a `tool_result` whose call is not
        // visible in this run (the call row was hidden — `image_read` writes one
        // — or the call never landed here). The reader's pairing has nothing to
        // attach it to, so it renders as a row of its own (ExploreBlock's
        // "standalone" branch) — and a chip reading "(0 步)" over a block that
        // expands into rows is the count disagreeing with the block, which is
        // the one thing `steps` must never do.
        //
        // The definition stays ADDITIVE across the parts a page boundary splits
        // a run into, which is what lets the frontend fuse those parts and keep
        // one stable number (t-01412679 field report 1).
        let visible_calls: std::collections::HashSet<&str> = run
            .iter()
            .filter(|(_, e)| transcript_row_of(e) == TranscriptRow::Member && e.role == "tool_call")
            .filter_map(|(_, e)| {
                e.metadata
                    .as_ref()
                    .and_then(|m| m.get("tool_call_id"))
                    .and_then(|v| v.as_str())
            })
            .collect();
        let mut steps: u32 = 0;
        for (_, e) in run.iter() {
            // Only what the reader can see is a step: the run's span may also
            // cover INVISIBLE rows (a hidden row between two members), and those
            // render nothing (see [`TranscriptRow`]).
            if transcript_row_of(e) != TranscriptRow::Member {
                continue;
            }
            match e.role.as_str() {
                "thought" => steps += 1,
                "tool_result" => {
                    let call_id = e
                        .metadata
                        .as_ref()
                        .and_then(|m| m.get("tool_call_id"))
                        .and_then(|v| v.as_str());
                    if !call_id.is_some_and(|id| visible_calls.contains(id)) {
                        steps += 1;
                    }
                }
                "tool_call" => {
                    steps += 1;
                    if tools.len() >= EXPLORE_STUB_TOOLS_CAP {
                        tools_truncated = true;
                        continue;
                    }
                    tools.push(
                        e.metadata
                            .as_ref()
                            .and_then(|m| m.get("tool_name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or(""),
                    );
                }
                _ => {}
            }
        }
        let raw_count = last_idx - first_idx + 1;
        let mut meta = serde_json::json!({
            "start": first_idx,
            "end": last_idx + 1,
            "raw_count": raw_count,
            "steps": steps,
            "tools": tools,
        });
        if tools_truncated {
            meta["tools_truncated"] = serde_json::json!(true);
        }
        // Forward the run's artifact facts (files/images, online documents).
        // The banner built from them is the CLIENT's business (ADR-119); the
        // fold's only duty here is not to lose data it happened to read: the
        // fact-carrying rows are about to be replaced by this one. Recomputing
        // on every read (never persisted) keeps the stored `tool_result`
        // metadata the single author of the fact. An empty run adds no key, so
        // a plain run costs exactly what it cost before.
        // Backfill the doc-removal fact for a run recorded before the Runtime
        // stamped it: on THIS read path the removal is still in the result
        // content, and an old session's banner must lose the card of a document
        // that is gone exactly as a live turn does (a session recorded before the
        // stamp otherwise shows a card pointing into the doc service's trash
        // forever). Read-time only and never persisted, the same rule as the
        // forwarding below — the stored row stays the author of its metadata —
        // and the tool knowledge stays in the doc adapter, not in the registry.
        let mut metadatas: Vec<Option<serde_json::Value>> = Vec::with_capacity(run.len());
        for (_, e) in run.iter() {
            let mut metadata = e.metadata.clone();
            if e.role == "tool_result"
                && let Some(meta) = metadata.as_mut()
            {
                crate::middleware::domain::agent::doc_deliverables::backfill_removal(meta, &e.content);
            }
            metadatas.push(metadata);
        }
        let facts =
            crate::middleware::domain::agent::artifact_facts::fold_run(metadatas.iter().map(|m| m.as_ref()));
        if !facts.is_empty() {
            meta["facts"] = serde_json::json!(facts);
        }
        let stub = ConversationEntry {
            id: run[0].1.id.clone(),
            ts: run[0].1.ts.clone(),
            role: "assistant".to_string(),
            content: String::new(),
            metadata: Some(meta),
            kind: Some(ENTRY_KIND_EXPLORE_STUB.to_string()),
        };
        // Entries between the run's ends can only be explore rows (the run
        // is maximal), so nothing was dropped; but emit the run's members
        // nowhere — that is the whole point of the stub.
        run.clear();
        out.push(stub);
    };

    for (di, entry) in entries {
        // `entries` is ascending by construction, so a run is contiguous in
        // coordinates UNLESS a corrupt line was skipped between two rows. A
        // gap means the stub would advertise rows the reader never saw and
        // the detail fetch would silently include an unknown line — end the
        // run instead.
        let contiguous = run.last().is_none_or(|(prev, _)| di == prev + 1);
        match transcript_row_of(&entry) {
            // A run member opens the run, or continues it while the coordinates
            // stay contiguous.
            TranscriptRow::Member if contiguous => run.push((di, entry)),
            TranscriptRow::Member => {
                flush(&mut run, &mut out, true);
                run.push((di, entry));
            }
            // An invisible row is not a record: it cannot open, extend or close
            // a run as far as the READER is concerned. Inside a run it is
            // swallowed — the span has to cover it anyway, because `start` /
            // `end` are raw coordinates and the detail read addresses them —
            // and outside one it is simply not part of the page.
            TranscriptRow::Hidden => {
                if !run.is_empty() && contiguous {
                    run.push((di, entry));
                }
            }
            // Anything the reader sees as its own record ends the run.
            TranscriptRow::Barrier => {
                flush(&mut run, &mut out, true);
                out.push(entry);
            }
        }
    }
    // Final flush. When the page holds the newest rows, its trailing run is
    // left raw (see the doc comment: pending authorization + live growth).
    flush(&mut run, &mut out, !page_reaches_log_tail);
    out
}



/// Read a data-coordinate window **paired with each entry's true coordinate**.
///
/// Unlike [`read_messages_paginated`], a line whose JSON cannot be parsed does not
/// shift the coordinates reported for the lines after it: every entry is paired with
/// the `data_index` the index holds for its own byte span. Any caller that *persists*
/// coordinates must use this — a truncated last line is the normal shape of a crash
/// mid-append, and arithmetic on a compressed page would then point every later
/// coordinate one row early. A persisted coordinate that names the wrong row is not a
/// display glitch: the projection cache has no invalidation path (ADR-106 D5), so a
/// block would render somebody else's message forever.
pub(crate) fn read_entries_indexed(
    path: &Path,
    start_idx: u64,
    end_idx: u64,
) -> Result<Vec<(u64, ConversationEntry)>> {
    if std::fs::metadata(path)?.len() == 0 {
        return Ok(Vec::new());
    }
    let index = log_index_for(path);
    let mut idx = index.lock().unwrap();
    reconcile_log(path, &mut idx)?;

    let mut out: Vec<(u64, ConversationEntry)> = Vec::new();
    let mut file = std::fs::File::open(path)?;
    // Spans are in file order and `data_index` increases with it, so the window ends
    // at the first span past `end_idx` — same bounded walk the paginated reader does.
    for span in idx.spans.iter() {
        let Some(di) = span.data_index else { continue };
        if di < start_idx {
            continue;
        }
        if di >= end_idx {
            break;
        }
        let Some(text) = read_log_span_text(&mut file, span)? else {
            continue;
        };
        match serde_json::from_str::<ConversationEntry>(&text) {
            Ok(e) => out.push((di, e)),
            Err(e) => tracing::warn!(
                data_index = di,
                error = %e,
                "skipping corrupt JSONL line; its coordinate is reported as absent"
            ),
        }
    }
    drop(idx); // release the index before the (allocating) return path
    Ok(out)
}

// ── ADR-021: Incremental read with line-number coordinates ─────────────────

/// The session's first human-authored turn, as the auto-title needs it.
///
/// One row, two audiences: on an agent-origin turn `body` is the machine envelope
/// (`[intent:2f3c…:analyze] {"title":…}`) the model reads, and `display_summary` is
/// the one-line human projection written beside it. They travel together because
/// they come from the SAME row — reading the log once per field would let the title
/// task see a row the other read missed (the two reads were not atomic) for no gain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstUserTurn {
    /// The row body as stored.
    pub body: String,
    /// The human projection's one-liner, when the row carries a usable one.
    pub display_summary: Option<String>,
}

impl FirstUserTurn {
    /// What the auto-title should describe.
    ///
    /// The human projection wins: an agent-origin turn named by its envelope is
    /// what made an execution tab read `[intent:2f3c…:analyze] …`. `None` when
    /// neither text says anything (a first turn that was attachments only) — the
    /// caller then falls back to the current message.
    pub fn title_seed(&self) -> Option<&str> {
        self.display_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| Some(self.body.as_str()).filter(|s| !s.trim().is_empty()))
    }
}

/// The first persisted `user` entry of a session's JSONL log.
///
/// Session-title generation uses this instead of the current turn's message: the
/// title must always describe the conversation's FIRST user turn. After a Stop the
/// async title task may still be running, and a follow-up message typed into the
/// same session must never become the title — neither through a second generation
/// task nor through a session restored from disk (a rebuilt session has no
/// in-memory title cache).
///
/// Internal runtime artifacts (output-budget nudges and the like) are skipped —
/// they are not user input. `None` when the log has no user row yet.
///
/// The one reader of "the session's first user row": both title facts come from it
/// (see [`FirstUserTurn`]), so the pagination loop exists once.
pub fn read_first_user_turn(path: &Path) -> Option<FirstUserTurn> {
    // The first user row sits at the head of the log; a couple of pages cover
    // the session-init / system rows that may precede it. Pages are only
    // walked when a log is unusually header-heavy.
    const PAGE: u32 = 16;
    const MAX_PAGES: u8 = 32;
    let mut offset = 0u64;
    for _ in 0..MAX_PAGES {
        let page = read_messages_paginated(path, offset, PAGE, false).ok()?;
        if let Some(entry) = page
            .messages
            .into_iter()
            .find(|e| e.role == "user" && !e.is_internal())
        {
            // The display projection's own rule says what "usable" means; this
            // reader must not keep a second copy of the key or the predicate.
            let display_summary = entry
                .metadata
                .as_ref()
                .and_then(crate::middleware::domain::agent::intent_turn::IntentDisplay::from_metadata)
                .map(|display| display.summary.trim().to_string())
                .filter(|summary| !summary.is_empty());
            return Some(FirstUserTurn {
                body: entry.content,
                display_summary,
            });
        }
        if page.limit == 0 {
            return None;
        }
        offset += u64::from(page.limit);
        if offset >= page.total {
            return None;
        }
    }
    None
}

/// The first user row's body, for callers that want nothing else.
pub fn read_first_user_message(path: &Path) -> Option<String> {
    read_first_user_turn(path).map(|turn| turn.body)
}

/// Read messages from a JSONL file since a given line-number coordinate.
///
/// ADR-021: This is the Runtime-side handler for incremental poll requests.
/// It returns:
/// - `messages`: new complete lines from JSONL with index >= `line_number`
/// - `streaming`: delta of the in-progress streaming line (if any)
/// - `total_lines`: current total line count in the JSONL file
///
/// # Arguments
/// - `path`: Path to the session JSONL file.
/// - `line_number`: Number of complete lines already read by the frontend
///   (a COUNT, not an index). The function returns lines with index >= line_number.
/// - `line_char_offset`: Number of characters already read from the streaming
///   line. The function returns only new characters after this offset.
/// - `streaming_lines`: Shared StreamingStateMap for in-progress lines.
/// - `session_id`: Session ID to look up in `streaming_lines`.
///
/// # Clamping
/// If `line_number` exceeds `total_lines` (e.g., JSONL was externally
/// truncated), it is clamped to `total_lines`. Similarly, if the streaming
/// line's `char_offset` is less than the requested `line_char_offset`
/// (should not happen in normal operation), the full content is returned.
pub fn read_messages_since(
    path: &Path,
    line_number: usize,
    line_char_offset: usize,
    streaming_lines: &StreamingStateMap,
    session_id: &str,
    cached_total_lines: usize,
) -> Result<ReadMessagesSinceResult> {
    // ADR-022: Use `cached_total_lines` (committed_lines from the writer
    // thread) as the authoritative count.  Unlike the old `total_lines`
    // which was incremented before the async disk write, `committed_lines`
    // is only incremented AFTER the write — so it never lies about what's
    // actually on disk. On cold paths (counter not yet populated) the log
    // index provides the count — first touch reconciles once per session
    // per process, later calls only scan appended bytes.
    let total_lines = if cached_total_lines > 0 {
        cached_total_lines
    } else {
        physical_line_count(path)
    };

    // Clamp line_number to total_lines (defensive against external truncation)
    let line_number = line_number.min(total_lines);

    // Read new complete lines from JSONL (lines with index >= line_number).
    // line_number is a COUNT (number of lines already read by the frontend),
    // so the first unread line is at index line_number (0-based). Like the
    // old reader this is unbounded above: lines the writer committed after
    // `total_lines` was sampled are still delivered in this pass.
    let mut messages: Vec<ConversationEntry> = Vec::new();
    let index = log_index_for(path);
    if let Ok(mut idx) = index.lock()
        && reconcile_log(path, &mut idx).is_ok()
        && line_number < idx.spans.len()
        && let Ok(mut file) = std::fs::File::open(path)
    {
        for span in &idx.spans[line_number..] {
            let Ok(Some(text)) = read_log_span_text(&mut file, span) else {
                continue;
            };
            if let Ok(entry) = serde_json::from_str::<ConversationEntry>(&text) {
                messages.push(entry);
            }
        }
    }

    // Read streaming line delta — clone under read lock, compute delta outside lock
    // to minimize write-lock contention from concurrent Delta appends.
    let streaming = {
        let map = streaming_lines.read().unwrap();
        map.get(session_id).map(|sl| StreamingLine {
            line_number: sl.line_number,
            role: sl.role.clone(),
            message_id: sl.message_id.clone(),
            accumulated_content: sl.accumulated_content.clone(),
            started_at: sl.started_at.clone(),
            started_at_ms: sl.started_at_ms,
            interleaved: sl.interleaved.clone(),
        })
    };
    let streaming = streaming.map(|sl| {
        let current_len = sl.accumulated_content.chars().count();
        // ADR-022: Detect stale `line_char_offset` from a previous streaming
        // line that has since been flushed to JSONL (role transition triggers
        // flush + new line). Applying a stale offset here would skip the
        // beginning of this fresh line and permanently drop its opening
        // characters.
        //
        // Case 1: `line_number < sl.line_number` — the frontend's line number
        //   is behind, so the offset belongs to a previous (now flushed) line.
        // Case 2: `line_char_offset > current_len` — the offset exceeds the
        //   current content length, which is impossible for this line (the
        //   offset is always set to `current_len` in our response). It must
        //   be from a previous (longer) line that was flushed.
        // In both cases, reset to 0 to return the full content of this line.
        let effective_offset = if line_number < sl.line_number || line_char_offset > current_len {
            0
        } else {
            line_char_offset
        };
        let delta_content: String = sl
            .accumulated_content
            .chars()
            .skip(effective_offset)
            .collect();
        StreamingLineDelta {
            line: sl.line_number,
            role: sl.role,
            content: delta_content,
            char_offset: current_len,
        }
    });

    Ok(ReadMessagesSinceResult {
        messages,
        streaming,
        total_lines,
    })
}

/// Backend-cursor variant of [`read_messages_since`].
///
/// Instead of receiving `line_number` / `line_char_offset` from the frontend,
/// this function takes a [`DeliveryCursor`] that the backend maintains
/// per-session.  It returns at most `limit` complete JSONL lines, plus the
/// streaming delta, plus a `has_more` flag for batch catch-up.
///
/// ## Batch delivery
///
/// When the cursor lags far behind `total_lines` (e.g. the session was in
/// the background for minutes), this function returns at most `limit` lines
/// and sets `has_more = true`.  The caller should immediately poll again
/// until `has_more` is false.
///
/// ## Streaming delta
///
/// The streaming delta is always returned (even during batch catch-up) so
/// the frontend can update the streaming placeholder incrementally.
///
/// ## Stale char_offset detection
///
/// If `cursor.line_number < streaming.line_number`, the `char_offset` belongs
/// to a previous (now flushed) streaming line and is reset to 0 — same logic
/// as [`read_messages_since`].
pub fn read_messages_since_cursor(
    path: &Path,
    cursor: DeliveryCursor,
    limit: usize,
    streaming_lines: &StreamingStateMap,
    session_id: &str,
    cached_total_lines: usize,
) -> Result<ReadMessagesSinceCursorResult> {
    let total_lines = if cached_total_lines > 0 {
        cached_total_lines
    } else {
        physical_line_count(path)
    };

    // Clamp cursor.line_number to total_lines (defensive against truncation).
    let start = cursor.line_number.min(total_lines);
    let end = (start + limit).min(total_lines);

    // Read complete lines [start..end) via the log index (seek per span,
    // no head-skip enumeration).
    let mut messages: Vec<ConversationEntry> = Vec::new();
    if start < end {
        let index = log_index_for(path);
        if let Ok(mut idx) = index.lock()
            && reconcile_log(path, &mut idx).is_ok()
            && let Ok(mut file) = std::fs::File::open(path)
        {
            let upper = end.min(idx.spans.len());
            for span in &idx.spans[start.min(upper)..upper] {
                let Ok(Some(text)) = read_log_span_text(&mut file, span) else {
                    continue;
                };
                if let Ok(entry) = serde_json::from_str::<ConversationEntry>(&text) {
                    messages.push(entry);
                }
            }
        }
    }

    let new_line_number = end;
    let has_more = new_line_number < total_lines;

    // Read streaming line delta.
    //
    // Only return streaming delta when the cursor has caught up to the
    // streaming line (new_line_number >= streaming.line_number).  During
    // batch catch-up (cursor behind streaming line), the delta is not
    // useful — the frontend is processing complete lines and the streaming
    // content will be delivered in full once the cursor catches up.
    let streaming = {
        let map = streaming_lines.read().unwrap();
        map.get(session_id).map(|sl| StreamingLine {
            line_number: sl.line_number,
            role: sl.role.clone(),
            message_id: sl.message_id.clone(),
            accumulated_content: sl.accumulated_content.clone(),
            started_at: sl.started_at.clone(),
            started_at_ms: sl.started_at_ms,
            interleaved: sl.interleaved.clone(),
        })
    };
    let streaming = streaming.and_then(|sl| {
        // Only return delta if cursor has caught up to this streaming line.
        if new_line_number < sl.line_number {
            return None;
        }
        let current_len = sl.accumulated_content.chars().count();
        // If cursor was behind the streaming line before reading complete
        // lines, the char_offset belongs to a previous (flushed) streaming
        // line and must be reset to 0.
        let effective_offset =
            if cursor.line_number < sl.line_number || cursor.char_offset > current_len {
                0
            } else {
                cursor.char_offset
            };
        let delta_content: String = sl
            .accumulated_content
            .chars()
            .skip(effective_offset)
            .collect();
        Some(StreamingLineDelta {
            line: sl.line_number,
            role: sl.role,
            content: delta_content,
            char_offset: current_len,
        })
    });

    let new_char_offset = streaming.as_ref().map(|s| s.char_offset).unwrap_or(0);

    Ok(ReadMessagesSinceCursorResult {
        messages,
        streaming,
        total_lines,
        has_more,
        new_cursor: DeliveryCursor {
            line_number: new_line_number,
            char_offset: new_char_offset,
        },
    })
}
