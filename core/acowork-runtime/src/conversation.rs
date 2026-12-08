//! Session lifecycle management and JSONL conversation file writing.
//!
//! Provides `ConversationSession` for managing a single session's JSONL file
//! and `ConversationWriter` for channel-based single-writer thread architecture.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::sync::oneshot;

use crate::error::Result;

use crate::agent::session_state::TodoItem;

// Re-export session meta types from `acowork_core::session_meta` so callers
// using `crate::conversation::SessionMeta` keep compiling while the data model
// lives where the `SessionMetaStore` trait lives.
//
// `TodoItem` / `TodoStatus` are NOT re-exported here: they live in
// `crate::agent::session_state` (kept as a thin re-export) and the two
// surfaces use the same type via `pub use` aliasing.
pub use acowork_core::session_meta::{
    ConfigField, ModelUsageEntry, SessionAuthority, SessionCapabilities, SessionMeta,
    SessionMetaStore, SessionPerf, SessionScope, SessionTokens, SessionToolPolicy,
    SessionVisibility, TitleSource, TokenStatsRow, model_usage_key,
};
// Plan D3: the provenance record a `user` row carries. Re-exported here because
// every writer of such a row already reaches the transcript through this module,
// and a second import path would invite a second name for the same fact.
pub use acowork_core::turn_speaker::{META_KEY_TURN_SPEAKER, SpeakerOrigin, TurnSpeaker};
use acowork_core::protocol::{ContextUsageSection, ModelCostInfo};
use acowork_core::providers::traits::UsageInfo;

/// Format version for the JSONL conversation file.
///
/// v3 (current): replaces `last_input_tokens` / `last_output_tokens` with a
///   structured `tokens` field on `SessionMeta`. See ADR-027.
const CONVERSATION_FORMAT_VERSION: u32 = 3;

/// Entry kind discriminator for `ConversationEntry.kind`.
pub const ENTRY_KIND_COMPACTION: &str = "compaction";

/// Entry kind of the branch-index projection row (ADR-129).
///
/// The row carries the rendered catalog of archived branches and, like a
/// compaction marker, is a **replay anchor**: on restore everything before the
/// last one is dropped, because it already lives in `branches/`. It is written
/// through the same synchronous writer command as the compaction marker (that
/// is what records its byte offset), which is why the two share a code path
/// even though they mean different things.
pub const ENTRY_KIND_BRANCH_INDEX: &str = "branch_index";

/// Entry kind for a synthetic *explore stub* row (t-01412679).
///
/// Emitted only by the `groups=stub` projection of `GET /sessions/{sid}/messages`:
/// a contiguous run of `thought` / `tool_call` / `tool_result` rows is replaced by
/// ONE stub carrying the run's data-index range and cheap scalars, so a page ships
/// bubbles plus explore metadata instead of every thought's full text. The stub
/// never reaches the JSONL — the log stays the raw row sequence, and the detail
/// endpoint (`GET /sessions/{sid}/messages/detail?start&end`) reads the run back
/// by the coordinates the stub advertises.
pub const ENTRY_KIND_EXPLORE_STUB: &str = "explore_stub";

/// Metadata key marking an entry as an *internal runtime artifact* (e.g. the
/// output-budget nudge injected by `AgentLoop::handle_output_budget_exhausted`).
///
/// Value is boolean `true`. See [`ConversationEntry::is_internal`] for the
/// reader contract.
pub const META_KEY_INTERNAL: &str = "internal";

/// Metadata key of the retired intent-rotation handoff notice. Rows carrying it
/// were written as context for the model, never for the reader — the same
/// invisibility as [`META_KEY_INTERNAL`], kept as a second key only because the
/// sessions already on disk spell it that way.
pub const META_KEY_ROTATION_HANDOFF: &str = "rotation_handoff";

/// A single line in the conversation JSONL file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationEntry {
    /// Unique message ID (UUID v4)
    pub id: String,
    /// ISO 8601 timestamp with millisecond precision
    pub ts: String,
    /// For regular messages: "user" | "assistant" | "thought" | "tool_call" | "tool_result" | "system".
    /// For compaction events: still set to "system" so legacy readers degrade gracefully,
    /// but `kind` should be checked first.
    pub role: String,
    /// Full message content. For `kind="compaction"`, this carries the summary text.
    pub content: String,
    /// Optional metadata (e.g. tool_call_id, tool_name, or `CompactionEventMeta`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<serde_json::Value>,
    /// Entry kind. `None` or `"message"` denotes a regular message (default).
    /// `"compaction"` denotes an LLM-driven compaction event.
    /// Added in JSONL v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl ConversationEntry {
    /// Whether this entry is an internal runtime artifact rather than a genuine
    /// conversation turn.
    ///
    /// Marked by [`ConversationSession::append_internal_message`] with
    /// `metadata.internal = true`. The contract for readers is:
    ///
    /// - **Do not surface it to the user.** The Desktop filters these entries
    ///   out of the chat transcript when loading history.
    /// - **Do not replay it as a conversation turn.** The session restorer
    ///   skips them, because an interrupted turn is never resumed after a
    ///   restart — replaying a nudge would leak a stale internal instruction
    ///   into subsequent turns.
    pub fn is_internal(&self) -> bool {
        self.metadata
            .as_ref()
            .and_then(|m| m.get(META_KEY_INTERNAL))
            .and_then(|v| v.as_bool())
            == Some(true)
    }

    /// Whether this entry is INVISIBLE to the transcript.
    ///
    /// Invisible means "written for the model or for replay fidelity, never
    /// rendered": internal runtime artifacts ([`Self::is_internal`]) and the
    /// retired intent-rotation handoff notices. The Desktop deletes exactly
    /// these rows when it builds the transcript (`convertConversationEntry`),
    /// and the page projection deletes them before it segments runs — see
    /// [`TranscriptRow`] for why that order is load-bearing.
    pub fn is_hidden(&self) -> bool {
        hidden_flag(self.metadata.as_ref())
    }

    /// The authorship `name` this row was written with, for a `user` row only.
    ///
    /// The runtime reaches the model by giving a notice the `User` role and a
    /// `name` (`acowork_core::message_origin::INJECTED_NOTICE_NAME`), and the
    /// writer records that same name under `metadata.name`. A reader that
    /// replays the row must put it back on the `ChatMessage`: drop it and the
    /// notice returns as ordinary user speech — which is how a shell-job
    /// completion came back as a `<user_intent>` requirement after a restart.
    ///
    /// `role: "system"` rows report nothing: they are runtime-added *parts* of
    /// a turn (attachment, context ref, agent identity), a different fact whose
    /// encoding is the role itself.
    pub fn notice_name(&self) -> Option<&str> {
        acowork_core::message_origin::persisted_user_row_name(
            &self.role,
            self.metadata.as_ref(),
        )
    }
}

/// The complete set of metadata keys that make a row invisible to the
/// transcript — the ONLY place that list is spelled.
///
/// [`ConversationEntry::is_hidden`] asks it of a parsed entry and
/// [`continues_record_log_row`] asks it of a raw line's metadata (the index scan
/// cannot afford to materialise an entry per row). Two copies of the list would
/// let the record map and the collapse disagree about whether a row is
/// passable, which is a page boundary drawn through the middle of a run.
fn hidden_flag(metadata: Option<&serde_json::Value>) -> bool {
    metadata_flag(metadata, META_KEY_INTERNAL)
        || metadata_flag(metadata, META_KEY_ROTATION_HANDOFF)
}

/// Is `key` set to boolean `true` in this metadata object?
fn metadata_flag(metadata: Option<&serde_json::Value>, key: &str) -> bool {
    metadata
        .and_then(|m| m.get(key))
        .and_then(|v| v.as_bool())
        == Some(true)
}

/// How one log row participates in the reader's transcript.
///
/// This is the ONE definition of the transcript's row taxonomy. Four consumers
/// share it, and they must not diverge:
///
/// - the log index's per-row record map ([`LogIndex::record_continues`]), which
///   lets a page boundary be moved onto a record boundary;
/// - [`snap_to_record_boundaries`], which walks that map;
/// - [`collapse_explore_runs`], which decides what a stub stands for;
/// - the page / detail projections, which decide what the wire carries.
///
/// Why three classes and not two: a run is a property of the TRANSCRIPT, not of
/// the log. A row the transcript does not have cannot open, extend or close
/// anything — but the run's coordinates are raw log coordinates, so the
/// projection still has to know the row is there. Two classes cannot express
/// "present in the file, absent from the conversation": with two, an invisible
/// row had to be either a member or a boundary, and both are wrong. As a
/// boundary it split one run into two chips (the reported "two consecutive
/// explore blocks, the first stuck on 'exploring'" — the invisible
/// `<tool_image>` row `image_read` writes mid-run did exactly that); as a member
/// it would claim the reader can see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptRow {
    /// A row the reader sees as part of an explore run (`thought` /
    /// `tool_call` / `tool_result`).
    Member,
    /// A row the reader never sees. It neither joins a run nor breaks one: an
    /// open run swallows it (extending the run's span, contributing no step),
    /// and outside a run it is dropped from the page entirely.
    Hidden,
    /// A row the reader sees as its own record (a bubble, an attachment part, a
    /// compaction card…). Always ends a run.
    Barrier,
}

/// Classify one row — the taxonomy's only implementation.
pub fn transcript_row(role: &str, hidden: bool) -> TranscriptRow {
    if hidden {
        return TranscriptRow::Hidden;
    }
    match role {
        "thought" | "tool_call" | "tool_result" => TranscriptRow::Member,
        _ => TranscriptRow::Barrier,
    }
}

/// [`transcript_row`] for a parsed entry.
pub fn transcript_row_of(entry: &ConversationEntry) -> TranscriptRow {
    transcript_row(&entry.role, entry.is_hidden())
}

/// Does this entry continue the record next to it instead of starting one?
///
/// Members and hidden rows do (a hidden row is not a record the reader can
/// address); a barrier does not. This is what the record-boundary bitmap stores,
/// so a page edge can never land where the reader would see a cut.
pub fn continues_record(entry: &ConversationEntry) -> bool {
    transcript_row_of(entry) != TranscriptRow::Barrier
}

/// Which record (block) a row belongs to — the transcript's answer, not a
/// reader's guess.
///
/// One row reaches a chat surface along two paths that must agree: the page
/// (`GET /sessions/{sid}/messages`, collapsed or raw) and the live stream
/// (`record_complete`). Until now only the page said anything about runs, so a
/// surface holding both had to reconstruct the block structure itself — from
/// array positions, coordinate arithmetic and wall-clock timestamps. That
/// reconstruction is what produced the reported "two consecutive explore
/// blocks, the still-running one on top": half a run stayed as raw rows beside
/// the stub that already spoke for those same rows.
///
/// So the block structure gets a single author: [`RecordTracker`], which is
/// nothing but the [`transcript_row`] taxonomy applied in log order plus the
/// identity of the row that opened the current record. Both paths consume it —
/// the page annotates its rows with it, `record_complete` carries it — and no
/// surface has to infer anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordIdentity {
    /// Id of the record's FIRST row.
    ///
    /// A member row (thought / tool_call / tool_result) inherits the run's first
    /// row id, so every row of one explore run reports the same value; a barrier
    /// row is its own record, so its id is its own. This is the same value an
    /// explore stub carries as its `id` ([`collapse_explore_runs`]), which makes
    /// "the stub for my block" an identity test instead of a range test.
    pub block_id: String,
    /// True while the record has no closing barrier after it — an explore run
    /// that is still growing. Derived from the log, never from a clock.
    ///
    /// A page whose window ends before the log's end reports `false` for every
    /// row: the run it ends on may be closed by a row the window cannot see.
    pub open: bool,
}

/// What the log now holds for a row that was just appended: its block identity
/// plus the row's OWN timestamp.
///
/// Both are facts of the stored row, not of the process that wrote it. A live
/// `record_complete` carries them verbatim so a surface can place the row where
/// the log put it — the previous behaviour (stamping a live row with the
/// reader's own clock) let the tail of one run sort AFTER a message the user had
/// already sent, which renders that tail as a second chip under the new turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendedRow {
    /// Which block (record) the row belongs to, and whether it is still open.
    pub identity: RecordIdentity,
    /// The row's `ts` exactly as the JSONL stores it (RFC 3339, ms). This is the
    /// same value the page returns for the row, so the two representations sort
    /// identically — one clock for the whole transcript.
    pub ts: String,
}

/// Stateful application of [`transcript_row`] in log order — the ONE place that
/// decides where a record begins.
///
/// Used by both paths over the same rows in the same order: the writer side
/// ([`ConversationSession::append_message_with_id`], so `record_complete` can
/// carry the identity), the page projection
/// ([`annotate_record_identities`]), and [`seed_record_tracker`] when a session
/// resumes mid-run.
#[derive(Debug, Default)]
pub struct RecordTracker {
    /// Id of the first row of the run currently open, if any.
    run_start: Option<String>,
}

impl RecordTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one row in and report the record it belongs to.
    pub fn observe(&mut self, entry: &ConversationEntry) -> RecordIdentity {
        match transcript_row_of(entry) {
            // A barrier is a record of its own and closes whatever run preceded
            // it.
            TranscriptRow::Barrier => {
                self.run_start = None;
                RecordIdentity {
                    block_id: entry.id.clone(),
                    open: false,
                }
            }
            // A member opens the run if none is open, else continues it.
            TranscriptRow::Member => {
                let block_id = self
                    .run_start
                    .get_or_insert_with(|| entry.id.clone())
                    .clone();
                RecordIdentity {
                    block_id,
                    open: true,
                }
            }
            // Invisible to the reader: inside a run it belongs to that run and
            // starts nothing; outside one it is not a record at all (the page
            // drops it), and reporting its own id keeps the value well-formed
            // without letting it open a run.
            TranscriptRow::Hidden => match &self.run_start {
                Some(start) => RecordIdentity {
                    block_id: start.clone(),
                    open: true,
                },
                None => RecordIdentity {
                    block_id: entry.id.clone(),
                    open: false,
                },
            },
        }
    }
}

/// The record identity of every row, in row order.
///
/// `window_reaches_log_end` is the page's own fact
/// ([`IndexedMessagesPage::reaches_log_tail`]): only a window that ends at the
/// log's end can see that a run is still open. Every other window reports
/// `open = false`, because the barrier that closes the run may sit one row past
/// the edge — a surface that assumed "open" from the last row it happens to hold
/// would keep a finished run spinning as "exploring". Inside a full window the
/// same rule applies per run: a barrier after it settles it, so only the
/// window's LAST record can be open.
pub fn annotate_record_identities<'a>(
    rows: impl IntoIterator<Item = &'a ConversationEntry>,
    window_reaches_log_end: bool,
) -> Vec<RecordIdentity> {
    annotate_record_identities_from(None, rows, window_reaches_log_end)
}

/// [`annotate_record_identities`] for a window that may start INSIDE a record.
///
/// Identity is a property of the log, not of the window a reader happens to
/// request. A raw page edge can fall in the middle of an explore run, and a
/// tracker started at that edge names the run after its first row *in the
/// window* — so the same run reports two `block_id`s depending on which page a
/// row lands in. Measured on a live session log: a `tool_call` and its own
/// `tool_result` came back with different block ids because the page boundary
/// sat between them, which is one run described as two, i.e. exactly the shape
/// a reader folds into two chips.
///
/// `seed` is that run's first row id, read from the log by
/// [`record_seed_before`]. A `None` seed means "the window opens a record",
/// which is the truth for every snapped window (`PageUnit::Records`) and for
/// every window that starts at coordinate 0.
pub fn annotate_record_identities_from<'a>(
    seed: Option<String>,
    rows: impl IntoIterator<Item = &'a ConversationEntry>,
    window_reaches_log_end: bool,
) -> Vec<RecordIdentity> {
    let rows: Vec<&ConversationEntry> = rows.into_iter().collect();
    let mut tracker = RecordTracker { run_start: seed };
    let mut ids: Vec<RecordIdentity> = rows.iter().map(|entry| tracker.observe(entry)).collect();
    // `observe` answers "is this row a member of a run" — it walks forward, so
    // it cannot see the barrier that closes that run later in the same window.
    // A run is OPEN only when nothing in the window follows it and the window
    // itself ends the log; everything before the last barrier is settled.
    let mut barrier_after = false;
    for (entry, id) in rows.iter().zip(ids.iter_mut()).rev() {
        if transcript_row_of(entry) == TranscriptRow::Barrier {
            id.open = false;
            barrier_after = true;
        } else if barrier_after || !window_reaches_log_end {
            id.open = false;
        }
    }
    ids
}

/// Rebuild a [`RecordTracker`] from the tail of an existing log, so a session
/// that resumes mid-run keeps that run's identity instead of opening a second
/// block for it.
///
/// Walks backwards from the last row and stops at the first barrier; within that
/// trailing run the EARLIEST member is the record's first row — the same row
/// [`collapse_explore_runs`] names in a stub's `id`. A hidden row cannot be that
/// row: outside a run the page drops it, so it can never open one.
pub fn seed_record_tracker(path: &Path) -> RecordTracker {
    RecordTracker { run_start: record_seed_before(path, None) }
}

/// First row id of the record still in progress just before coordinate
/// `start` — the log's own answer, read the same way for every reader.
///
/// Walks backwards from `start` (or from the log's end when `start` is `None`)
/// and stops at the first barrier; within that trailing run the EARLIEST member
/// is the record's first row, which is the row [`collapse_explore_runs`] names
/// in a stub's `id`. A hidden row can never be that row: outside a run the page
/// drops it, so it cannot open one.
fn record_seed_before(path: &Path, start: Option<u64>) -> Option<String> {
    let index = log_index_for(path);
    let mut guard = index.lock().ok()?;
    reconcile_log(path, &mut guard).ok()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut seed: Option<String> = None;
    for span in guard.spans.iter().rev() {
        let Some(di) = span.data_index else { continue };
        if start.is_some_and(|s| di >= s) {
            continue;
        }
        let Some(text) = read_log_span_text(&mut file, span).ok().flatten() else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<ConversationEntry>(&text) else {
            continue;
        };
        match transcript_row_of(&entry) {
            TranscriptRow::Barrier => return seed,
            TranscriptRow::Member => seed = Some(entry.id),
            // Belongs to the run if there is one; never opens it.
            TranscriptRow::Hidden => {}
        }
    }
    seed
}

/// [`record_seed_before`] for a page window that starts at `start`: the identity
/// the first member row in that window would have had if the window had not cut
/// the log.
pub fn record_seed_at(path: &Path, start: u64) -> Option<String> {
    if start == 0 {
        return None;
    }
    record_seed_before(path, Some(start))
}

/// Structured metadata payload for `kind="compaction"` entries.
///
/// Stored in `ConversationEntry.metadata` as a JSON object so legacy
/// readers can still parse the entry as opaque metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEventMeta {
    /// First entry id covered by the summary (inclusive).
    /// May be empty if the compaction occurred before any message id was
    /// recorded (e.g. forced manual trigger on an empty session — pathological).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compacted_from_id: String,
    /// Last entry id covered by the summary (inclusive).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compacted_to_id: String,
    /// ADR-061: compression level (1-8) applied by this compaction event.
    /// Diagnostic only; the restorer anchors on the event's *position* in
    /// the log, not on this value.
    pub level: u8,
    /// Compaction model used (diagnostic only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// History token estimate before compaction (diagnostic only).
    pub before_tokens: u64,
    /// History token estimate after compaction (diagnostic only).
    pub after_tokens: u64,
}

// ── Attachment metadata (ADR-046) ──────────────────────────────────────────
//
// Every attachment is persisted as a `ConversationEntry` with `role: "system"`
// and `metadata` carrying one of the variants below. The frontend uses
// `metadata.type` to choose a renderer (chip / thumbnail / file link).
//
// ADR-046 replaces the prior flat `document_upload` metadata and the
// lossy `attached_context` payload. Five types cover every user-attached
// item (file upload, image upload, workspace file, workspace selection,
// workspace folder).

/// Discriminator tag for `AttachmentMeta`. The on-disk value is stable
/// across versions — adding new variants is a forward-compatible change.
pub const ATTACHMENT_TYPE_FILE_UPLOAD: &str = "file_upload";
pub const ATTACHMENT_TYPE_IMAGE_UPLOAD: &str = "image_upload";
pub const ATTACHMENT_TYPE_ATTACHED_FILE: &str = "attached_file";
pub const ATTACHMENT_TYPE_ATTACHED_SELECTION: &str = "attached_selection";
pub const ATTACHMENT_TYPE_ATTACHED_FOLDER: &str = "attached_folder";

/// Discriminated union for `ConversationEntry.metadata` on attachment
/// entries. The serialized form is a flat JSON object with a `"type"`
/// field (e.g. `{"type":"file_upload","document_id":"...","filename":"..."}`)
/// — matched by the frontend's `metadata.type` branch dispatch.
///
/// All variants serialize without a wrapping object so existing readers
/// that ignore `metadata` continue to parse the entry as a benign system
/// note.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachmentMeta {
    /// User-uploaded document (PDF/DOCX/PPTX/XLSX). Filesystem blob is at
    /// `<work_dir>/files/<sanitized_stem>_<document_id>.<safe_ext>` —
    /// see [`crate::usecases::attachment::on_disk_name`].
    FileUpload(FileUploadMeta),
    /// User-uploaded image (PNG/JPG). Filesystem blob is at
    /// `<work_dir>/files/<sanitized_stem>_<document_id>.<safe_ext>` —
    /// see [`crate::usecases::attachment::on_disk_name`].
    /// `width`/`height` are best-effort
    /// hints supplied by the desktop frontend (which uses `new Image()` to
    /// read real dimensions); a CLI client may omit them and the renderer
    /// falls back to `<img onLoad>` natural sizing.
    ImageUpload(ImageUploadMeta),
    /// User-attached workspace file (read-only reference, not copied).
    AttachedFile(AttachedFileMeta),
    /// User-attached workspace selection with explicit line range.
    AttachedSelection(AttachedSelectionMeta),
    /// User-attached workspace folder. Directory contents are NOT copied;
    /// the LLM is expected to walk the path on demand via its own tools.
    AttachedFolder(AttachedFolderMeta),
}

/// Metadata for a user-uploaded document (PDF/DOCX/PPTX/XLSX).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct FileUploadMeta {
    /// Content hash + random suffix identifying the blob on disk
    /// (`<work_dir>/files/<sanitized_stem>_<document_id>.<safe_ext>`,
    /// see [`crate::usecases::attachment::on_disk_name`]).
    pub document_id: String,
    pub filename: String,
    /// Lowercase extension without the dot (e.g. "pdf", "docx").
    pub format: String,
    pub size_bytes: u64,
}

/// Metadata for a user-uploaded image (PNG/JPG).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct ImageUploadMeta {
    pub document_id: String,
    pub filename: String,
    pub format: String,
    pub size_bytes: u64,
    /// Optional real pixel width, supplied by clients that can read it
    /// (e.g. desktop frontend via `new Image()`). `None` is allowed — the
    /// renderer falls back to the browser's natural sizing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Optional real pixel height, supplied alongside `width`. Same
    /// fallback rules apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

/// Metadata for a workspace file attached via "Add to Chat". The path
/// points at the original file on disk — no copy is made.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct AttachedFileMeta {
    pub abs_path: String,
    pub name: String,
}

/// Metadata for a workspace selection attached via "Add to Chat" with
/// an explicit line range.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct AttachedSelectionMeta {
    pub abs_path: String,
    pub name: String,
    /// 1-based start line (inclusive).
    pub start_line: u32,
    /// 1-based end line (inclusive).
    pub end_line: u32,
}

/// Metadata for a workspace folder attached via "Add to Chat". Contents
/// are NOT copied — the LLM uses its own tools to enumerate / read files
/// on demand.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct AttachedFolderMeta {
    pub abs_path: String,
    pub name: String,
}

/// Discriminator tag for [`MessagePartMeta`]. Parallel to the
/// `ATTACHMENT_TYPE_*` tags and sharing the same `metadata.type` field: both
/// describe a `system` entry that is a **part of the user turn above it**
/// rather than a message of its own.
pub const MESSAGE_PART_TYPE_CONTEXT_REF: &str = "context_ref";

/// Metadata for a [`MessagePartMeta::ContextRef`] entry (ADR-107).
///
/// The block's markdown body is the entry's `content` — not a metadata field —
/// so a reader that knows nothing about references (a dump, the search index,
/// a plain transcript view) still sees the text instead of an empty row with
/// an opaque payload. `kind` is the one thing metadata must carry: it decides
/// the label the human reads and the header the model reads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct ContextRefMeta {
    /// One of `acowork_core::message_ref::REF_KIND_*`.
    pub kind: String,
}

/// Discriminated union for `ConversationEntry.metadata` on entries that are a
/// **part of the turn above them** rather than a message of their own.
///
/// One union, one `metadata.type` discriminator, so the frontend keeps a single
/// branch shape for "is this row part of the user block above me?" and adding a
/// part type cannot collide with an attachment's tag.
///
/// Serialized flat, like [`AttachmentMeta`]: `{"type":"context_ref",
/// "kind":"chat_background"}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePartMeta {
    /// A reference block belonging to the `user` row above it (ADR-107). The
    /// body is the entry's `content`.
    ContextRef(ContextRefMeta),
}

/// Commands sent to the background writer thread.
pub enum WriterCommand {
    /// Append a conversation entry to the JSONL file.
    AppendEntry(ConversationEntry),
    /// Append a compaction marker entry synchronously.
    ///
    /// Behaviourally identical to [`WriterCommand::AppendEntry`] for a
    /// `kind == "compaction"` entry, but the writer sends a reply on
    /// `done` only **after** it has seeked, written the entry, and updated
    /// the shared `last_compaction_offset` Arc.
    ///
    /// This synchronous handshake is required so that the caller (typically
    /// `ConversationSession::append_compaction_event`) can guarantee that
    /// the very next `write_meta()` reads a non-stale `last_compaction_offset`
    /// from the shared Arc. Without it, the writer thread is fire-and-forget
    /// and any `write_meta()` racing the writer would observe `None`
    /// and persist a stale meta file, defeating ADR-024's O(1) restore offset.
    ///
    /// Uses `std::sync::mpsc::SyncSender` rather than `tokio::sync::oneshot`
    /// because the writer is a `std::thread` (uses `blocking_recv` on the
    /// tokio mpsc above) and the caller is invoked from inside the async
    /// session-task loop — `tokio::oneshot::blocking_recv` panics if called
    /// from within a tokio runtime context, while a std sync_channel is
    /// safe to block on from any context (async task or not).
    ///
    /// Compaction is rare (only at 80%+ context pressure), so the
    /// synchronous blocking cost is negligible.
    AppendCompactionEntry {
        entry: ConversationEntry,
        done: std::sync::mpsc::SyncSender<()>,
    },
    /// ADR-060 v2 §5.4: synchronous flush — call `file.flush()` and reply on
    /// `done` once all previously-enqueued `AppendEntry` commands have been
    /// physically written to disk. Used by the compact-and-inject path to
    /// guarantee the synthetic `tool_call` / `tool_result` rows appended
    /// after the compaction event are durable before `compact_history_if_needed`
    /// returns, so a process restart immediately after compaction does not
    /// race the writer and lose the round.
    ///
    /// Without this handshake, the writer is fire-and-forget and the test
    /// harness (and any caller that depends on post-compaction durability)
    /// could observe a JSONL file that does not yet contain the injected
    /// round — `restore_history_from_jsonl` would then return just the
    /// compaction marker, and the canonical todo state would be lost.
    ///
    /// As with `AppendCompactionEntry`, `tokio::oneshot` is safe here because
    /// the writer awaits via `blocking_recv` and the caller's `.await` on the
    /// returned receiver hops back to the async runtime context.
    Flush { done: oneshot::Sender<()> },
    /// ADR-106 D4/D5 + the terminal-card doorbell ordering: a *synchronous*
    /// FIFO barrier. The writer replies on `done` only after it has reached this
    /// command, which — single-consumer FIFO — means every previously-enqueued
    /// `RoundSnapshot` has already run its (synchronous) `append_record` into the
    /// round side table. The round doorbell (`publish_round_state`) rides the
    /// chunk channel, a path the writer cannot order against; ringing it without
    /// this barrier lets the Chat be told to re-read before the record it names
    /// is durable, so a finished block reads its old "running" state until the
    /// next remount or the interval backstop.
    ///
    /// Uses `std::sync::mpsc::SyncSender` (not `tokio::oneshot`) because the
    /// caller is the synchronous `publish_round_state`, reachable from inside a
    /// tokio task where `tokio::oneshot::blocking_recv` would panic; a std
    /// sync_channel is safe to block on from any context.
    SyncBarrier { done: std::sync::mpsc::SyncSender<()> },
    /// ADR-106 D2/D4: write a round snapshot line into the session's round side
    /// table.
    ///
    /// Sent by [`ConversationSession::end_round`] (terminal) and
    /// [`ConversationSession::snapshot_round`] (non-terminal, e.g. the card a round
    /// is blocked on). Routed through the writer channel rather than written
    /// directly so the side table keeps the *same* single writer as the JSONL —
    /// a snapshot enqueued after an entry can never land before it (ADR-092).
    RoundSnapshot {
        round_id: String,
        terminal: bool,
        status: Option<String>,
        card: Option<serde_json::Value>,
    },
    /// ADR-106 D3/D4: make a round addressable in the index **before** the Chat row
    /// that references it can be read.
    ///
    /// Ordered through the same writer channel as the JSONL and the snapshots, for
    /// two reasons: the side table keeps its single writer (ADR-092), and FIFO with
    /// the entry appends means the marker is on disk before the round's first row
    /// snapshot — which is what lets the later snapshot carry the coordinate over it.
    ///
    /// Synchronous (`done` replies only after the line is flushed): the caller writes
    /// a Chat reference row immediately afterwards, and a reader that can see that row
    /// must be able to resolve the round it names.
    AnnounceRound {
        round_id: String,
        done: std::sync::mpsc::SyncSender<()>,
    },
    /// Replace the log with its tail from `from_offset`.
    ///
    /// Everything before it has been archived into `branches/B-*.jsonl` and must
    /// not be read as context again — **this** is what makes an archive real. If
    /// the span stayed in the log, every reader would have to infer where the
    /// archived part ends, which is why a byte anchor existed at all.
    ///
    /// Synchronous: the caller commits the branch artifacts first and must not
    /// return to the loop before the log agrees with them.
    TruncateFront {
        from_offset: u64,
        done: std::sync::mpsc::SyncSender<()>,
    },
    /// Flush and shut down the writer.
    Shutdown(oneshot::Sender<()>),
}

/// Background writer that exclusively owns the JSONL file handle.
///
/// ADR-024: the writer no longer manages a metadata header line.
/// Metadata is stored in a separate per-session file (`meta/{session_id}.json`).
pub struct ConversationWriter {
    /// `None` only for the instant a truncate holds it closed: Windows refuses to
    /// replace a file that a handle still has open.
    file: Option<std::fs::File>,
    receiver: mpsc::UnboundedReceiver<WriterCommand>,
    /// ADR-024: absolute byte offset of the most recent compaction marker,
    /// shared with `ConversationSession` (the writer updates it on every
    /// compaction write; the session reads it in `build_meta`).
    /// `None` if no compaction has been written during this writer's lifetime.
    last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
    /// ADR-022: Committed line count — incremented after each successful
    /// disk write so `read_messages_since` never sees a count ahead of
    /// the actual file.
    committed_lines: Arc<AtomicUsize>,
    /// Path of the JSONL file (for post-write log-index reconciliation).
    log_path: PathBuf,
    /// Shared line index for this log. The writer advances it after every
    /// successful write and BEFORE incrementing `committed_lines`, so a
    /// reader that observes `committed_lines = N` is guaranteed to find an
    /// index covering at least N lines (ADR-022 ordering invariant).
    log: Arc<Mutex<LogIndex>>,
    /// ADR-106 D4: path of this session's round side table.
    rounds_path: PathBuf,
    /// ADR-106 D2: the round currently being appended, shared with
    /// [`ConversationSession`] so the turn code can read back what the writer saw.
    active_round: Arc<Mutex<crate::rounds::ActiveRound>>,
}

impl ConversationWriter {
    /// Create a new writer.
    #[allow(clippy::too_many_arguments)] // thread-handoff ctor; a struct here only hides the call site
    fn new(
        file: std::fs::File,
        receiver: mpsc::UnboundedReceiver<WriterCommand>,
        last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
        committed_lines: Arc<AtomicUsize>,
        log_path: PathBuf,
        log: Arc<Mutex<LogIndex>>,
        rounds_path: PathBuf,
        active_round: Arc<Mutex<crate::rounds::ActiveRound>>,
    ) -> Self {
        Self {
            file: Some(file),
            receiver,
            last_compaction_offset,
            committed_lines,
            log_path,
            log,
            rounds_path,
            active_round,
        }
    }

    /// The open log handle. Panics only if a truncate left it closed, which would
    /// be a bug in this file rather than a runtime condition.
    fn file(&mut self) -> &mut std::fs::File {
        self.file
            .as_mut()
            .expect("writer file is closed (truncate did not reopen)")
    }

    /// §6/§7 fast path: fold the line just written into the log index without
    /// re-reading the file. The writer is the sole appender while a session is
    /// active, so the appended `(offset, len)` always continues the index; the
    /// rare desync (an external writer truncated or rotated the log) falls back
    /// to a full reconcile so the shared index never drifts from disk. Called
    /// before `committed_lines` advances (ADR-022): a reader that sees the new
    /// count can always resolve it against the index.
    ///
    /// Returns the line's ADR-050 **data index** (its position among `Data`
    /// lines), or `None` when the line is blank / a legacy header — the coordinate
    /// ADR-106 D4 records in the round side table.
    fn commit_appended_line(
        &self,
        offset: u64,
        len: u64,
        record_continues: bool,
        starts_turn: bool,
    ) -> Option<u64> {
        let mut idx = match self.log.lock() {
            Ok(g) => g,
            Err(_) => return None,
        };
        let continues = offset == idx.end && idx.spans.last().is_none_or(|s| s.terminated);
        if continues {
            let data_index = idx.total_data;
            idx.total_data += 1;
            idx.spans.push(LogSpan {
                offset,
                len,
                terminated: true,
                kind: LogLineKind::Data,
                data_index: Some(data_index),
            });
            // The record map is appended in the SAME breath as the span and the
            // coordinate — the three are one row's three views. A fast path that
            // advances `total_data` without it desyncs the map from the
            // coordinates, and `snap_to_record_boundaries` then reads past its
            // end (the record page returns 500 and the chat surface renders
            // empty). `record_continues.len()` is therefore an invariant of
            // the index, not a hint.
            idx.record_continues.push(record_continues);
            idx.turn_starts.push(starts_turn);
            idx.end = offset + len;
            Some(data_index)
        } else {
            if let Err(e) = reconcile_log(&self.log_path, &mut idx) {
                tracing::warn!("conversation writer: log index reconcile failed: {e}");
                return None;
            }
            idx.spans.last().and_then(|s| s.data_index)
        }
    }

    /// ADR-106 D2/D4: fold one committed entry into the round index.
    ///
    /// The round identity comes from the entry's own metadata, never from its
    /// position — D2 forbids inferring a round from ordering. Snapshot writes are
    /// best-effort: a side-table failure must never cost the transcript its entry,
    /// so every error path here is a `warn` (ADR-097 disposability).
    fn note_round(&self, entry: &ConversationEntry, data_index: u64) {
        if entry
            .metadata
            .as_ref()
            .and_then(|m| m.get(crate::rounds::META_KEY_ROUND_ID))
            .is_none()
        {
            return;
        }
        let mut guard = match self.active_round.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let records = guard.note_entry(entry, data_index);
        drop(guard);
        for rec in records {
            if let Err(e) = crate::rounds::append_record(&self.rounds_path, &rec) {
                tracing::warn!(
                    path = %self.rounds_path.display(),
                    round_id = %rec.round_id,
                    error = %e,
                    "rounds index: snapshot append failed (entry itself is durable)"
                );
            }
        }
    }

    /// ADR-106 D3/D4: record a round in the side table ahead of its first row, and
    /// make it the one this writer tracks.
    ///
    /// Two things have to be true at the moment the Chat's reference row becomes
    /// visible: the index knows the round (or a projection read answers "not found"
    /// for a run that is about to happen — and D5 caches that answer forever), and the
    /// tracker holds it (or the turn's own `end_round` is refused as "for a round the
    /// writer does not hold", leaving the round open with no way to close it).
    ///
    /// A continuation (the round is already the tracked one) keeps its coordinates; a
    /// round the index already knows is resumed *as recorded*, so a turn that writes no
    /// user row cannot erase the coordinate the transcript still has.
    /// Drop everything before `from_offset` from the log (see
    /// [`WriterCommand::TruncateFront`]).
    ///
    /// Three things are positional and all three die with those bytes: the log
    /// index (reconciled from what is left), the round side table (its
    /// coordinates address rows that no longer exist — deleted, so the first
    /// reader rebuilds it), and the compaction offset.
    fn truncate_front(&mut self, from_offset: u64) -> std::io::Result<()> {
        let bytes = std::fs::read(&self.log_path)?;
        let mut cut = from_offset.min(bytes.len() as u64) as usize;
        if cut > 0 && bytes.get(cut - 1) != Some(&b'\n') {
            // A byte inside a JSON line would leave half a row behind: land on the
            // next newline instead.
            cut = match bytes
                .get(cut..)
                .and_then(|tail| tail.iter().position(|b| *b == b'\n'))
            {
                Some(i) => cut + i + 1,
                None => bytes.len(),
            };
        }
        let tmp = self.log_path.with_extension("jsonl.cut");
        {
            let mut f = std::fs::File::create(&tmp)?;
            std::io::Write::write_all(&mut f, &bytes[cut..])?;
            f.sync_data()?;
        }
        self.file = None; // Windows will not replace a file that is still open
        std::fs::rename(&tmp, &self.log_path)?;
        self.file = Some(std::fs::OpenOptions::new().append(true).open(&self.log_path)?);

        {
            let mut idx = self
                .log
                .lock()
                .map_err(|_| std::io::Error::other("log index poisoned"))?;
            *idx = LogIndex::default();
            reconcile_log(&self.log_path, &mut idx)?;
            self.committed_lines.store(idx.spans.len(), Ordering::Relaxed);
        }
        let _ = std::fs::remove_file(&self.rounds_path);
        if let Ok(mut offset) = self.last_compaction_offset.lock() {
            *offset = None;
        }
        if let Ok(mut round) = self.active_round.lock() {
            *round = crate::rounds::ActiveRound {
                round_id: String::new(),
                user: None,
                answer: None,
                status: None,
                card: None,
            };
        }
        tracing::info!(
            path = %self.log_path.display(),
            dropped = cut,
            kept = bytes.len() - cut,
            "archive: trunk truncated to the unarchived tail"
        );
        Ok(())
    }

    fn announce_round(&mut self, round_id: &str) {
        let ts = crate::rounds::now_ts();
        // Index first: the marker only says "this round exists", so it is safe even if
        // the tracker transition below turns out to be a continuation.
        let known = crate::rounds::announce_round(&self.rounds_path, round_id, &ts);
        let mut guard = match self.active_round.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.round_id == round_id {
            return;
        }
        // The round this writer was holding is not coming back: close it before the
        // slot is reused, exactly as a first stamped entry of another round would.
        if let Some(closed) = guard.forced_closure(&ts)
            && let Err(e) = crate::rounds::append_record(&self.rounds_path, &closed)
        {
            tracing::warn!(
                path = %self.rounds_path.display(),
                round_id = %closed.round_id,
                error = %e,
                "rounds index: forced closure append failed while announcing"
            );
        }
        // Resume what the index already recorded — but only an **open** round. A
// terminal record is the round's final word (D5): a re-delivered id must not
// inherit its status, and the new turn's own rows/`end_round` describe what
// this attempt did.
        let resumed = known.as_ref().filter(|rec| !rec.terminal);
        *guard = crate::rounds::ActiveRound {
            round_id: round_id.to_string(),
            // With nothing to resume the first user row this turn writes supplies the
            // coordinate; until then the round is recorded with none, which the
            // projection answers as "open, nothing yet".
            user: resumed.and_then(|rec| rec.user),
            answer: resumed.and_then(|rec| rec.answer),
            status: resumed.and_then(|rec| rec.status.clone()),
            card: resumed.and_then(|rec| rec.card.clone()),
        };
    }

    /// Run the writer loop. Blocks until Shutdown is received.
    fn run(mut self) {
        while let Some(cmd) = self.receiver.blocking_recv() {
            match cmd {
                WriterCommand::AppendEntry(entry) => {
                    let is_compaction = entry.kind.as_deref() == Some(ENTRY_KIND_COMPACTION);
                    // Capture absolute offset before writing (seek(End(0))
                    // positions us at the byte where the entry will land).
                    let abs_offset = if is_compaction {
                        match self.file().seek(std::io::SeekFrom::End(0)) {
                            Ok(pos) => Some(pos),
                            Err(e) => {
                                tracing::error!("Failed to seek for compaction entry: {}", e);
                                None
                            }
                        }
                    } else {
                        None
                    };
                    match self.write_entry(&entry, abs_offset.is_some()) {
                        Err(e) => tracing::error!("Failed to write conversation entry: {}", e),
                        Ok((start, len)) => {
                            // ADR-022: advance the log index, then committed_lines,
                            // AFTER the entry is physically written to disk. This
                            // guarantees read_messages_since never sees a line count
                            // ahead of the actual file contents, and the index always
                            // backs a count a reader resolves against it.
                            let data_index = self
                                .commit_appended_line(
                                    start,
                                    len,
                                    continues_record(&entry),
                                    starts_turn(&entry),
                                );
                            self.committed_lines.fetch_add(1, Ordering::Relaxed);
                            // ADR-106 D4: record the round coordinate of the line we
                            // just committed while its position is exactly known.
                            if let Some(data_index) = data_index {
                                self.note_round(&entry, data_index);
                            }
                            if let Some(abs) = abs_offset {
                                // ADR-024: absolute offset (no header to subtract from).
                                if let Ok(mut guard) = self.last_compaction_offset.lock() {
                                    *guard = Some(abs);
                                }
                                tracing::debug!(abs_offset = abs, "Recorded compaction offset");
                            }
                        }
                    }
                }
                WriterCommand::AppendCompactionEntry { entry, done } => {
                    // Synchronous compaction write: capture the offset,
                    // write the entry, and update the shared Arc — all
                    // before sending the reply on `done`. Callers (see
                    // `ConversationSession::append_compaction_event`) block
                    // on `done` so the very next `write_meta()` is
                    // guaranteed to read a fresh `last_compaction_offset`.
                    let abs_offset = match self.file().seek(std::io::SeekFrom::End(0)) {
                        Ok(pos) => Some(pos),
                        Err(e) => {
                            tracing::error!("Failed to seek for compaction entry: {}", e);
                            None
                        }
                    };
                    match self.write_entry(&entry, abs_offset.is_some()) {
                        Err(e) => tracing::error!("Failed to write compaction entry: {}", e),
                        Ok((start, len)) => {
                            // A compaction marker is never part of a round (D4: the
                            // projection reads user / assistant rows only), so the
                            // returned coordinate is deliberately not folded.
                            let _ = self.commit_appended_line(
                                start,
                                len,
                                continues_record(&entry),
                                starts_turn(&entry),
                            );
                            self.committed_lines.fetch_add(1, Ordering::Relaxed);
                            if let Some(abs) = abs_offset {
                                if let Ok(mut guard) = self.last_compaction_offset.lock() {
                                    *guard = Some(abs);
                                }
                                tracing::debug!(abs_offset = abs, "Recorded compaction offset (sync)");
                            }
                        }
                    }
                    // Always reply, even on failure, so the caller never
                    // deadlocks waiting for a `done` that never arrives.
                    // The std sync_channel `send` only fails if the
                    // receiver was dropped (caller panicked before
                    // `recv`), which we treat as benign.
                    let _ = done.send(());
                }
                WriterCommand::TruncateFront { from_offset, done } => {
                    if let Err(e) = self.truncate_front(from_offset) {
                        // The branch artifacts are already durable, so the archive
                        // itself is not lost — only the log still carries the span.
                        tracing::error!(
                            path = %self.log_path.display(),
                            from_offset,
                            error = %e,
                            "archive: log truncate failed; archived rows are still in the log"
                        );
                    }
                    let _ = done.send(());
                }
                WriterCommand::AnnounceRound { round_id, done } => {
                    self.announce_round(&round_id);
                    let _ = done.send(());
                }
                WriterCommand::RoundSnapshot {
                    round_id,
                    terminal,
                    status,
                    card,
                } => {
                    let rec = match self.active_round.lock() {
                        Ok(mut guard) => {
                            // The round must be the one the writer holds — but it need not
                            // have a coordinate yet: a round is announced before its first
                            // row is written (see `rounds::announce_round`), and a turn that
                            // dies before writing its opener still owes the Chat its real
                            // outcome. Refusing that snapshot is what left such a round
                            // recorded-but-forever-open, i.e. a block that never settles.
                            if guard.round_id != round_id {
                                tracing::warn!(
                                    round_id = %round_id,
                                    tracked = %guard.round_id,
                                    "rounds index: snapshot for a round the writer does not hold"
                                );
                                continue;
                            }
                            let mut rec = guard.snapshot(
                                terminal,
                                card.clone(),
                                status.clone(),
                                &crate::rounds::now_ts(),
                            );
                            if terminal && card.is_none() {
                                // An explicit close means nothing is pending: the card a
                                // `waiting` snapshot published was resolved by the very turn
                                // that answers it, so a completed round must not come back
                                // still holding a question. Inheriting is right only for
                                // `forced_closure`, where the round really was abandoned
                                // mid-wait — and a terminal record is cached forever (D5),
                                // so this is the difference between an honest block and a
                                // permanently lying one.
                                rec.card = None;
                            }
                            if !rec.terminal {
                                // A published non-terminal state sticks: the next
                                // coordinate snapshot must not erase the status or the
                                // card, because the fold is last-wins over every record
                                // of the round.
                                guard.status = rec.status.clone();
                                guard.card = rec.card.clone();
                            }
                            rec
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "rounds index: active-round lock poisoned, skipping snapshot");
                            continue;
                        }
                    };
                    if let Err(e) = crate::rounds::append_record(&self.rounds_path, &rec) {
                        tracing::warn!(
                            path = %self.rounds_path.display(),
                            round_id = %round_id,
                            error = %e,
                            "rounds index: snapshot append failed"
                        );
                        continue;
                    }
                    if rec.terminal {
                        // A terminal snapshot is final by contract (D4), so the writer
                        // forgets the round. Without this, the next round's first
                        // stamped entry would force-close a round that already has an
                        // outcome and overwrite it with `interrupted` (fold is
                        // last-wins).
                        if let Ok(mut guard) = self.active_round.lock()
                            && guard.round_id == rec.round_id
                        {
                            *guard = crate::rounds::ActiveRound::default();
                        }
                    }
                }
                WriterCommand::Shutdown(tx) => {
                    if let Err(e) = self.file().flush() {
                        tracing::error!("Failed to flush conversation file: {}", e);
                    }
                    let _ = tx.send(());
                    break;
                }
                WriterCommand::Flush { done } => {
                    // ADR-060 v2 §5.4: drain any pending AppendEntry commands
                    // first by the simple fact that this arm is reached AFTER
                    // them in FIFO channel order — we are the single consumer
                    // thread. Then `flush()` so the OS commits the writes.
                    if let Err(e) = self.file().flush() {
                        tracing::error!(
                            "Failed to flush conversation file on Flush command: {}",
                            e
                        );
                    }
                    // Always reply, even on failure, so the caller never
                    // deadlocks waiting for a `done` that never arrives.
                    let _ = done.send(());
                }
                WriterCommand::SyncBarrier { done } => {
                    // FIFO single-consumer: reaching this arm means every prior
                    // `RoundSnapshot` already ran its synchronous
                    // `append_record`. Flush the JSONL too so a caller that
                    // depends on transcript durability is covered by the same
                    // barrier, then reply.
                    if let Err(e) = self.file().flush() {
                        tracing::error!(
                            "Failed to flush conversation file on SyncBarrier: {}",
                            e
                        );
                    }
                    let _ = done.send(());
                }
            }
        }
    }

    /// Write a single entry as a JSON line.
    ///
    /// Builds the complete line in memory first, then issues a single
    /// `write_all` call so the OS can apply atomicity for small writes.
    /// Follows up with `sync_data` to flush to disk.
    ///
    /// If `already_positioned` is `true`, the file cursor is already at the
    /// end (set by the caller who captured the pre-write absolute offset).
    ///
    /// Returns the absolute `(start_offset, byte_len)` of the line actually
    /// written (including the trailing newline) so the caller can fold it into
    /// the log index in O(1) without a read-back.
    fn write_entry(
        &mut self,
        entry: &ConversationEntry,
        already_positioned: bool,
    ) -> std::io::Result<(u64, u64)> {
        if !already_positioned {
            // Seek to end for append; handles resume where file position may be at 0
            self.file().seek(std::io::SeekFrom::End(0))?;
        }
        let start = self.file().stream_position()?;
        // Build the complete line in memory first to ensure atomic write
        let mut line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        let len = line.len() as u64;
        // Single write_all call — OS-level atomicity for small writes
        self.file().write_all(line.as_bytes())?;
        self.file().sync_data()?;
        Ok((start, len))
    }
}

// ── Log index: request paths never read the whole JSONL ──────────────
//
// Design iron rule: no request / tool-read path may load or count every line
// of a session log. Line counts, pagination windows, and incremental tails
// are served from a small in-memory index per log path. A full byte scan
// happens at most once per session per process (first-touch reconciliation,
// see `calibrate_open`); afterwards the index only reads bytes appended
// since the previous scan.

/// Classification of one physical JSONL line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLineKind {
    /// A conversation entry (possibly corrupt JSON — it still counts as a
    /// line, matching the pre-index pagination `total` semantics).
    Data,
    /// Whitespace-only line — skipped by pagination.
    Blank,
    /// Legacy v1 metadata header on line 0 — skipped by pagination.
    Header,
}

/// Byte extent of one physical line in the log.
#[derive(Debug, Clone, Copy)]
struct LogSpan {
    /// Absolute byte offset of the line's first byte.
    offset: u64,
    /// Byte length including the trailing newline.
    len: u64,
    /// Whether the line ended with a newline on disk.
    terminated: bool,
    kind: LogLineKind,
    /// Position among the `Data` lines (pagination / ADR-050 coordinates).
    data_index: Option<u64>,
}

/// Incremental index over one JSONL log file.
#[derive(Debug, Default)]
struct LogIndex {
    /// Physical lines in file order. `read_messages_since*` numbering matches
    /// `BufRead::lines().enumerate()` exactly — blanks and a final
    /// unterminated line are counted, nothing else.
    spans: Vec<LogSpan>,
    /// Number of `Data` lines: the pagination `total`.
    total_data: u64,
    /// `record_continues[i]` — does the data row at coordinate `i` continue the
    /// record next to it instead of starting one ([`continues_record`]: an
    /// explore-run member or an invisible row)? Built and reconciled alongside
    /// `spans`, so a page boundary can be moved onto a RECORD boundary without
    /// touching the file: the record stream is a property of the log, not of the
    /// window a caller happened to ask for. One bool per row, appended
    /// incrementally like `spans`.
    record_continues: Vec<bool>,
    /// `turn_starts[i]` — does the data row at coordinate `i` OPEN a turn (a
    /// human `user` row)? One bool per row, appended in the same breath as
    /// `record_continues`, so the turn stream is a property of the log and not
    /// of whatever window a caller asked for. This is what lets
    /// `GET /sessions/{sid}/turns` answer "how many turns are there" and "which
    /// coordinates is turn N" without re-reading the file per request.
    turn_starts: Vec<bool>,
    /// Byte length of the file at the last scan; equal to the file size when
    /// the index is up to date.
    end: u64,
}

/// Process-wide registry of per-log-path indexes.
static LOG_INDEXES: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<LogIndex>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Get (or register) the shared index for `path`.
fn log_index_for(path: &Path) -> Arc<Mutex<LogIndex>> {
    let mut map = LOG_INDEXES.lock().unwrap();
    map.entry(path.to_path_buf())
        .or_insert_with(|| Arc::new(Mutex::new(LogIndex::default())))
        .clone()
}

/// Drop any scanned state for `path` (fresh / truncated file).
fn reset_log_index(path: &Path) {
    let index = log_index_for(path);
    if let Ok(mut idx) = index.lock() {
        *idx = LogIndex::default();
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|w| w == needle)
}

fn is_blank_bytes(body: &[u8]) -> bool {
    body.iter().all(u8::is_ascii_whitespace)
}

/// The marker pair legacy readers used to recognise the v1 metadata header
/// line. Only checked against line 0 (a mid-file data line whose *content*
/// happens to mention both markers must not vanish from pagination).
///
/// A genuine data line always serializes a `ConversationEntry`, which carries
/// both `role` and `content`; the v1 metadata header carries neither. Requiring
/// their absence keeps a first message whose body happens to embed the two
/// marker tokens from being misread as a header — and, in
/// `strip_legacy_header_line`, from being physically deleted.
fn looks_like_meta_header(body: &[u8]) -> bool {
    contains_bytes(body, b"\"version\"")
        && contains_bytes(body, b"\"session_id\"")
        && !contains_bytes(body, b"\"role\"")
        && !contains_bytes(body, b"\"content\"")
}

/// Bring `idx` up to date with the bytes currently on disk.
///
/// Cost is O(bytes appended since the last scan): only the new tail is read
/// and no JSON parsing happens beyond line classification. A truncated or
/// rotated file resets the index and forces one full re-scan. A previously
/// unterminated tail is re-scanned because the writer may have completed it.
fn reconcile_log(path: &Path, idx: &mut LogIndex) -> std::io::Result<()> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            *idx = LogIndex::default();
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let file_len = file.metadata()?.len();
    if file_len < idx.end {
        // External truncation / rotation — rebuild from scratch.
        *idx = LogIndex::default();
    }
    let mut scan_from = idx.end;
    if let Some(last) = idx.spans.last().copied()
        && !last.terminated
    {
        // Re-scan the unterminated tail: bytes may have been appended.
        idx.spans.pop();
        if last.kind == LogLineKind::Data {
            idx.total_data -= 1;
            idx.record_continues.pop();
            idx.turn_starts.pop();
        }
        scan_from = last.offset;
    }
    if scan_from == file_len {
        idx.end = file_len;
        return Ok(());
    }
    let mut reader = BufReader::new(file);
    reader.seek(std::io::SeekFrom::Start(scan_from))?;
    let mut pos = scan_from;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let terminated = buf.last() == Some(&b'\n');
        let body = if terminated {
            &buf[..buf.len() - 1]
        } else {
            &buf[..]
        };
        let kind = if is_blank_bytes(body) {
            LogLineKind::Blank
        } else if pos == 0 && looks_like_meta_header(body) {
            LogLineKind::Header
        } else {
            LogLineKind::Data
        };
        let data_index = if kind == LogLineKind::Data {
            let i = idx.total_data;
            idx.total_data += 1;
            // Record classification happens HERE, in the same scan that
            // assigns the coordinate: the record stream and the pagination
            // coordinates are two views of one pass, so they cannot disagree
            // about where a run begins.
            idx.record_continues.push(continues_record_log_row(body));
            // …and the turn map, in the same pass for the same reason: a turn
            // boundary is a property of the row, not of a page read later.
            idx.turn_starts.push(starts_turn_log_row(body));
            Some(i)
        } else {
            None
        };
        idx.spans.push(LogSpan {
            offset: pos,
            len: buf.len() as u64,
            terminated,
            kind,
            data_index,
        });
        pos += buf.len() as u64;
        if !terminated {
            break;
        }
    }
    idx.end = pos;
    Ok(())
}

/// Read the raw text of one indexed span (without the line terminator).
///
/// Returns `None` when the byte range is no longer on disk (a concurrent
/// truncate raced the scan) — callers treat that like the corrupt lines the
/// legacy readers skipped. Invalid UTF-8 is lossily decoded; the subsequent
/// JSON parse then fails and the line is skipped, like before.
fn read_log_span_text(
    file: &mut std::fs::File,
    span: &LogSpan,
) -> std::io::Result<Option<String>> {
    let mut buf = vec![0u8; span.len as usize];
    file.seek(std::io::SeekFrom::Start(span.offset))?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..])? {
            0 => break,
            n => filled += n,
        }
    }
    if filled == 0 {
        return Ok(None);
    }
    buf.truncate(filled);
    if buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

/// Cold-path physical line count for `read_messages_since`-style coordinates
/// when the writer's `committed_lines` counter is not yet populated.
///
/// Backed by the log index: the first call per session per process performs
/// one full scan (first-touch reconciliation); later calls only read appended
/// bytes. Replaces the old per-request `count_jsonl_lines` full pass.
pub fn physical_line_count(path: &Path) -> usize {
    let index = log_index_for(path);
    let mut idx = match index.lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };
    if reconcile_log(path, &mut idx).is_err() {
        return 0;
    }
    idx.spans.len()
}

/// Open-time calibration (design iron rule 3: the ONE allowed full pass,
/// once per session per process).
///
/// 1. Strip a legacy v1 metadata header line from line 0 (rewrite-once).
/// 2. Full reconcile of the log index.
/// 3. Drop an unterminated tail line left by a crashed writer: the resume
///    path would otherwise append onto it and glue two entries together.
///
/// Returns the physical line count after calibration. MUST be called before
/// the writer opens the file handle: on Windows, renaming over a file with
/// open handles fails.
fn calibrate_open(path: &Path) -> std::io::Result<usize> {
    strip_legacy_header_line(path)?;
    let index = log_index_for(path);
    let mut idx = index.lock().unwrap();
    reconcile_log(path, &mut idx)?;
    if let Some(last) = idx.spans.last().copied()
        && !last.terminated
    {
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.set_len(last.offset)?;
        idx.spans.pop();
        if last.kind == LogLineKind::Data {
            idx.total_data -= 1;
            idx.record_continues.pop();
            idx.turn_starts.pop();
        }
        idx.end = last.offset;
        tracing::warn!(
            offset = last.offset,
            "conversation: truncated unterminated tail line (crash repair)"
        );
    }
    Ok(idx.spans.len())
}

/// Remove a legacy metadata header line at line 0 (v1 files, or hand-edited
/// JSONL). One-time migration rewrite — the read paths no longer classify
/// every line against the header markers.
fn strip_legacy_header_line(path: &Path) -> std::io::Result<()> {
    let mut file = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut first = Vec::new();
    {
        let mut reader = BufReader::new(&mut file);
        reader.read_until(b'\n', &mut first)?;
    }
    let body = if first.last() == Some(&b'\n') {
        &first[..first.len() - 1]
    } else {
        &first[..]
    };
    if first.is_empty() || !looks_like_meta_header(body) {
        return Ok(());
    }
    // Read everything after the header line and rewrite the file without it.
    file.seek(std::io::SeekFrom::Start(first.len() as u64))?;
    let mut rest = Vec::new();
    file.read_to_end(&mut rest)?;
    drop(file);
    let tmp = {
        let mut name = path.as_os_str().to_os_string();
        name.push(".header-strip.tmp");
        PathBuf::from(name)
    };
    std::fs::write(&tmp, &rest)?;
    std::fs::rename(&tmp, path)?;
    reset_log_index(path);
    tracing::info!("conversation: stripped legacy metadata header line at open");
    Ok(())
}

/// Initial configuration for creating a new `ConversationSession`.
///
/// Replaces a long positional parameter list with named fields, making call
/// sites self-documenting and trivial to extend.
pub struct SessionConfig {
    pub agent_id: String,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
}

/// Manages a single conversation session's JSONL file.
///
/// `ConversationSession` is `Send + Sync` so it can be held by `AgentLoop`
/// in async contexts.
pub struct ConversationSession {
    session_id: String,
    agent_id: String,
    created_at: String,
    /// Currently persisted title, for deduplicating title writes and
    /// serving the `title()` getter without disk I/O.
    ///
    /// Two writers own this one string, and they are not symmetric:
    /// [`Self::set_generated_title`] (the Runtime's automatic title call)
    /// must never replace what [`Self::set_user_title`] (a human rename)
    /// wrote. [`Self::title_source`] is the fact that keeps them apart, and
    /// it is persisted, so the rule survives a restart.
    current_title: std::sync::Mutex<Option<String>>,
    /// Who authored [`Self::current_title`], mirrored from
    /// `SessionMeta::title_source`. `None` = absent on disk = generated
    /// (every row written before that column existed was auto-titled).
    ///
    /// This is the gate the automatic title path asks before writing: a
    /// session a human renamed is closed to it forever, not just until the
    /// next turn's checkpoint.
    title_source: std::sync::Mutex<Option<TitleSource>>,
    /// Per-session workspace selection, persisted in meta file.
    /// `None` or `"__agent_home__"` means the agent's home directory.
    /// Wrapped in Mutex for interior mutability so that both file persistence
    /// and in-memory state are updated atomically on the API side.
    workspace_id: std::sync::Mutex<Option<String>>,
    /// Per-session model selection (ADR-012).
    model: std::sync::Mutex<Option<String>>,
    /// Per-session provider selection (ADR-012).
    provider: std::sync::Mutex<Option<String>>,
    /// Per-session account selection (multi-account, ADR-012): which of the
    /// provider's accounts (API keys) this session uses. Persisted in the meta
    /// file; `None` = provider's first account.
    account_id: std::sync::Mutex<Option<String>>,
    /// Per-session reasoning effort override, persisted in meta file.
    reasoning_effort: std::sync::Mutex<Option<String>>,
    /// Per-session temperature override, persisted in meta file.
    temperature: std::sync::Mutex<Option<f32>>,
    /// Per-session context window override (ADR-074), persisted in meta
    /// file. `None` = no override (inherit the per-agent chain).
    context_window: std::sync::Mutex<Option<u64>>,
    /// ADR-076 §决策 4: owner of this session, mirrored from
    /// `SessionMeta.initiator`. Immutable after creation — the only writer
    /// is [`Self::set_initiator`], called by the creation path once.
    initiator: std::sync::Mutex<Option<String>>,
    /// ADR-076 §决策 4: read visibility, mirrored from
    /// `SessionMeta.visibility`. `None` = public (the default).
    visibility: std::sync::Mutex<Option<SessionVisibility>>,
    /// Design 27 §8.2: Chat session binding, mirrored from
    /// `SessionMeta.chat_session_id`. Stamped with `Members` visibility
    /// when a session is created from a `chat:` routing key.
    chat_session_id: std::sync::Mutex<Option<String>>,
    /// ADR-076 §决策 4 (rev.): human accounts with read-only awareness of
    /// this session, mirrored from `SessionMeta.aware_users`. Written once
    /// by the creation path (the Gateway-resolved seed carried on the
    /// Intent wire); never re-assigned. Empty for human-origin sessions.
    aware_users: std::sync::Mutex<Vec<String>>,
    /// Plan D2: human accounts that may **steer** this session — append turns
    /// and re-point the run at a usable model without owning it, mirrored from
    /// `SessionMeta.interveners`.
    ///
    /// A separate slot from `aware_users` although both are seeded from the
    /// same Gateway roster today: the two are different *tiers*, not different
    /// memberships, and collapsing them would let a future aware-but-read-only
    /// grant silently buy write access. Written once, like the awareness list.
    interveners: std::sync::Mutex<Vec<String>>,
    /// ADR-060: todo snapshot mirror (Block C source).
    ///
    /// The single persistence owner is [`ConversationSession`] — the
    /// runtime-side `SessionState.todos` mirrors into this via
    /// [`Self::set_todos`]; no double-writer.
    todos: std::sync::Mutex<Option<Vec<TodoItem>>>,
    /// Per-session tool narrowing, mirrored from `SessionMeta.tool_policy`.
    ///
    /// `None` = inherit the agent-level tool configuration. Owned by
    /// [`Self::set_tool_policy`] (the single persistence writer), and read by
    /// the session-open path and the tool-policy endpoint to compose the
    /// session's effective tool set. Must live here and not only in the
    /// store: [`Self::write_meta`] persists the whole row from memory, so a
    /// field the in-memory struct does not carry would be erased by the
    /// next unrelated meta write.
    tool_policy: std::sync::Mutex<Option<SessionToolPolicy>>,
    /// ADR-027: snapshot + cumulative token counts (raw Provider values).
    /// `None` means no LLM call has been recorded yet.
    tokens: std::sync::Mutex<Option<SessionTokens>>,
    /// Per-model usage breakdown, attributed per LLM call by provider/model.
    /// Mirrors `SessionMeta.model_usage`; folded by
    /// [`Self::apply_model_usage`] alongside [`Self::apply_llm_usage`]
    /// (same zero-skip gate, so Σ detail entries == the `tokens` totals).
    /// The store diffs the persisted map against the previous row inside the
    /// upsert transaction to maintain the agent-level `token_stats` table.
    /// `None` = no attributed call yet.
    model_usage: std::sync::Mutex<Option<std::collections::BTreeMap<String, ModelUsageEntry>>>,
    /// Per-session lifetime LLM-call counter, mirrored from
    /// `SessionMeta.llm_call_counter`. The single mutation owner is
    /// [`Self::bump_llm_call_counter`] (mirroring `accumulate_llm_usage`
    /// for tokens); `None` means no LLM call has been recorded yet.
    llm_call_counter: std::sync::Mutex<Option<u32>>,
    /// Session-level LLM speed / responsiveness accumulators, mirrored from
    /// `SessionMeta.perf`. The single mutation owner is
    /// [`Self::record_llm_round`] (via [`Self::apply_llm_perf`]); `None`
    /// means no call has produced a measurement yet.
    perf: std::sync::Mutex<Option<SessionPerf>>,
    /// Last calibrated session chars/token ratio, mirrored from
    /// `SessionMeta.model_ratio`. Written by [`Self::set_model_ratio`]
    /// after each reliable usage calibration.
    model_ratio: std::sync::Mutex<Option<f64>>,
    /// Running message count, incremented on every `append_message`.
    message_count: AtomicU64,
    /// The record (block) each appended row belongs to, folded in append order
    /// — the live half of [`RecordIdentity`].
    ///
    /// Append order IS log order: the writer is the log's only appender and
    /// consumes this session's channel FIFO (ADR-092), so a row's identity is
    /// decided here, synchronously, and the row reaches the file in the same
    /// sequence. Seeded from the log tail on `resume` so a run interrupted by a
    /// restart keeps its identity.
    ///
    /// `Arc`-shared across clones, like `active_round`: two clones that append
    /// must fold their rows into ONE tracker, or each would decide separately
    /// where a block begins. (A per-clone snapshot would be worse than useless
    /// here — it would silently hand out the id of a run the other clone
    /// closed.)
    records: Arc<Mutex<RecordTracker>>,
    /// Last time the meta file was written from `append_message`.
    /// Guards against excessive I/O from rapid `append_message` calls.
    last_meta_write: std::sync::Mutex<Instant>,
    sender: mpsc::UnboundedSender<WriterCommand>,
    /// Path to the JSONL file (for session-level distillation on close).
    session_file_path: PathBuf,
    /// Path to the conversations directory (for meta file writes).
    conversations_dir: PathBuf,
    /// ADR-106 D4: path of this session's round side table (`{sid}.jsonl.rounds`).
    rounds_path: PathBuf,
    /// ADR-106 D2: the round new writes are stamped with.
    ///
    /// Set by [`Self::begin_round`] at the turn boundary, cleared by
    /// [`Self::end_round`]. `None` between turns — entries written outside a turn
    /// (session-init rows, injected todo rounds, compaction markers) carry no
    /// stamp and therefore belong to no round, which is exactly what D2 requires.
    round_stamp: std::sync::Mutex<Option<String>>,
    /// ADR-106 D4: the writer's live view of the round being appended. Shared
    /// handle — the writer owns the coordinates, readers only observe them.
    active_round: Arc<Mutex<crate::rounds::ActiveRound>>,
    /// Channel for emitting config-change notifications.
    ///
    /// Config mutators send a `ConfigChange` snapshot through this channel
    /// after `write_meta()`. The relay publishes immediately (no throttle)
    /// to the retained `sessions/{sid}/config` MQTT topic.
    config_change_tx: mpsc::UnboundedSender<ConfigChange>,
    /// Channel for emitting state-change notifications.
    ///
    /// State mutators (message_count, tokens) and `emit_session_state()`
    /// send a `StateChange` snapshot through this channel. The relay
    /// coalesces behind a 3 s cooldown and publishes to the retained
    /// `sessions/{sid}/state` MQTT topic.
    state_change_tx: mpsc::UnboundedSender<StateChange>,
    /// ADR-047: monotonic config version counter.
    ///
    /// Incremented every time `apply_config()` mutates a config field.
    /// `SessionTask` polls this at turn boundaries to detect config
    /// changes that occurred during the previous inference turn and
    /// applies deferred LLM-side effects.
    config_version: AtomicU64,
    /// Cached runtime-only fields sourced from `SessionRuntimeSnapshot`
    /// via `update_runtime_state_cache()`. `ConversationSession` does not
    /// own `SessionRuntimeSnapshot` (it lives on `SessionState`), so
    /// these are cached here whenever `emit_session_state()` runs.
    /// `build_session_state_snapshot()` reads them to produce a complete
    /// `SessionState` proto.
    last_status: std::sync::Mutex<String>,
    last_ratio: std::sync::Mutex<f64>,
    last_context_usage: std::sync::Mutex<String>,
    /// Inbound intents routed into this session while it was busy, kept as the
    /// source of truth for the execution pending-queue projection (ADR-099,
    /// design 27 §5.5.5). Recorded by the routing path on enqueue and cleared
    /// by `SessionTask` when the intent is dequeued to start a turn; projected
    /// into the retained `SessionState` snapshot by
    /// [`Self::build_session_state_snapshot`]. Empty for an idle session.
    pending_intents: std::sync::Mutex<Vec<crate::agent::session_state::PendingIntent>>,
    /// ADR-126: agent-wide shell job registry — projected into
    /// `SessionState.background_shell_jobs` for the Desktop Pending Jobs strip.
    shell_jobs: std::sync::Mutex<Option<std::sync::Arc<crate::tools::shell_jobs::ShellJobManager>>>,
    /// Subagent counterpart of `shell_jobs`: the agent-wide registry, projected
    /// into `SessionState.background_subagent_jobs` so a session that is idle
    /// waiting for a subagent result can say so (subagent-async-task design §3).
    subagent_jobs:
        std::sync::Mutex<Option<std::sync::Arc<crate::tools::subagent::jobs::SubagentJobManager>>>,
    /// ADR-067: per-section byte sizes from the most recent LLM call.
    ///
    /// Cached as the typed `Vec<ContextUsageSection>` directly — no JSON
    /// round-trip — so [`Self::last_context_usage_sections`] can hand the
    /// list straight to `emit_session_state` for merging into the
    /// persisted-token-derived `ContextUsageInfo`. `None` until the first
    /// LLM call populates it via [`Self::cache_context_usage_sections`].
    last_context_usage_sections: std::sync::Mutex<Option<Vec<ContextUsageSection>>>,
    /// ADR-024: absolute byte offset of the most recent compaction marker
    /// in the JSONL. Shared with `ConversationWriter` (the writer updates
    /// it synchronously on every compaction write via
    /// `WriterCommand::AppendCompactionEntry`). `build_meta` reads it for
    /// persistence to `meta.json`. On `resume()` this is initialized from
    /// `meta.last_compaction_offset` so the next restore can use O(1)
    /// offset skip instead of falling back to the O(N) rposition scan.
    last_compaction_offset: Arc<std::sync::Mutex<Option<u64>>>,
    /// `true` only on the instance that owns this session's meta row.
    ///
    /// [`Clone`] hands out read-only snapshots — the config/state relays keep
    /// one alive purely so the notification channels do not close early. A
    /// snapshot's state is frozen at clone time, so letting [`Drop`] persist
    /// from it would overwrite the row with that stale snapshot (no title, no
    /// message count, no tokens) the moment the relay exits, which is *after*
    /// the owning instance's own drop write. Only the owner persists.
    meta_owner: bool,
}

impl std::fmt::Debug for ConversationSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationSession")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("config_version", &self.config_version)
            .finish()
    }
}

/// Config-change notification carrying the full proto snapshot.
///
/// ADR-043: replaces the config portion of the deleted `MetaChangeKind`.
/// Always published immediately by the relay (no throttle) - config
/// changes are low-frequency user actions.
#[derive(Debug, Clone)]
pub struct ConfigChange {
    /// The snapshot built by the mutator on the ORIGINAL ConversationSession.
    pub snapshot: acowork_core::mqtt_proto::SessionConfig,
}

/// State-change notification carrying the full proto snapshot.
///
/// ADR-043: replaces the runtime portion of the deleted `MetaChangeKind`
/// and the deleted `ChunkEvent::SessionStateChanged`. Coalesced by the
/// relay behind a 3 s cooldown - state changes are high-frequency
/// telemetry (message_count, tokens, status).
#[derive(Debug, Clone)]
pub struct StateChange {
    /// The snapshot built by the mutator on the ORIGINAL ConversationSession.
    pub snapshot: acowork_core::mqtt_proto::SessionState,
}

/// Per-call attribution for the per-model usage detail (`SessionMeta.model_usage`).
///
/// Folded into the in-memory detail map by [`ConversationSession::apply_model_usage`]
/// on every persisting usage call; `SqliteSessionMetaStore` then diffs the
/// persisted map against the row's previous value inside the upsert
/// transaction to maintain the agent-level `token_stats` aggregate.
/// Missing segments fold to `"unknown"` via [`model_usage_key`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ModelUsageAttribution<'a> {
    /// Provider id this call went to (`None` → `"unknown"`).
    pub provider_id: Option<&'a str>,
    /// Model id that served this call (`None` → `"unknown"`).
    pub model_id: Option<&'a str>,
    /// Estimated cost of this call in USD (`None` = price unknown —
    /// folds as "no cost known", never as free).
    pub cost_delta: Option<f64>,
}

/// Estimate one LLM call's cost from the model's price table and raw usage.
///
/// Cache tokens are deliberately NOT billed: `ModelCostInfo` only carries
/// input/output per-million prices (no cache unit prices exist), so cache
/// read/write contribute nothing to the estimate. Returns `None` when any
/// price is missing — "宁可 miss 也不估计".
pub fn estimate_call_cost(cost: Option<&ModelCostInfo>, usage: &UsageInfo) -> Option<f64> {
    let cost = cost?;
    let input = cost.input_per_million?;
    let output = cost.output_per_million?;
    // Mirror the ADR-027 zero-skip gate from `apply_llm_usage`: a provider
    // fallback reporting `prompt_tokens == 0` did not bill input either.
    let billed_input = if usage.prompt_tokens > 0 {
        usage.prompt_tokens
    } else {
        0
    };
    Some(
        billed_input as f64 / 1_000_000.0 * input
            + usage.completion_tokens as f64 / 1_000_000.0 * output,
    )
}

/// Minimum interval between meta file writes triggered by `append_message`.
///
/// Metadata-only mutations (title, model, provider, workspace) always write
/// immediately.  Only the high-frequency `append_message` path respects this
/// cooldown, capping meta write I/O regardless of conversation speed.
const META_WRITE_COOLDOWN_MS: u64 = 3000;

impl ConversationSession {
    /// Build a complete `SessionMeta` from the current in-memory state.
    fn build_meta(&self) -> SessionMeta {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let tokens = self.tokens.lock().ok().and_then(|t| t.clone());
        let llm_call_counter = self.llm_call_counter.lock().ok().and_then(|c| *c);
        // ADR-024: read the absolute byte offset of the most recent
        // compaction marker from the shared Arc. The writer updates this
        // synchronously via `WriterCommand::AppendCompactionEntry`, so the
        // value is fresh as long as compaction writes are awaited
        // (see `append_compaction_event`).
        let last_compaction_offset = self.last_compaction_offset.lock().ok().and_then(|g| *g);
        SessionMeta {
            interveners: self
                .interveners
                .lock()
                .ok()
                .map(|i| i.clone())
                .unwrap_or_default(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            created_at: self.created_at.clone(),
            initiator: self.initiator.lock().ok().and_then(|u| u.clone()),
            visibility: self.visibility.lock().ok().and_then(|v| *v),
            chat_session_id: self.chat_session_id.lock().ok().and_then(|c| c.clone()),
            aware_users: self
                .aware_users
                .lock()
                .ok()
                .map(|a| a.clone())
                .unwrap_or_default(),
            title: self.current_title.lock().ok().and_then(|t| t.clone()),
            workspace_id: self.workspace_id.lock().ok().and_then(|w| w.clone()),
            model: self.model.lock().ok().and_then(|m| m.clone()),
            provider: self.provider.lock().ok().and_then(|p| p.clone()),
            account_id: self.account_id.lock().ok().and_then(|a| a.clone()),
            reasoning_effort: self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            temperature: self.temperature.lock().ok().and_then(|t| *t),
            context_window: self.context_window.lock().ok().and_then(|c| *c),
            todos: self.todos.lock().ok().and_then(|t| t.clone()),
            tool_policy: self
                .tool_policy
                .lock()
                .ok()
                .and_then(|p| p.clone())
                .filter(|p| !p.is_empty()),
            message_count: self.message_count.load(Ordering::Relaxed),
            last_active_at: now,
            tokens,
            model_usage: self
                .model_usage
                .lock()
                .ok()
                .and_then(|m| m.clone())
                .filter(|m| !m.is_empty()),
            llm_call_counter,
            perf: self.perf.lock().ok().and_then(|p| p.clone()),
            model_ratio: self.model_ratio.lock().ok().and_then(|r| *r),
            last_compaction_offset,
            corrupted: false,
            title_source: self.title_source.lock().ok().and_then(|s| *s),
        }
    }

    /// Build a `SessionConfig` proto snapshot from the current in-memory state.
    ///
    /// ADR-043: carries only user-configurable fields (title, provider,
    /// model, reasoning_effort, temperature, workspace_id). Runtime
    /// telemetry is in `build_session_state_snapshot()`.
    ///
    /// Differs from the disk-side `SessionMeta` (built by `build_meta`) by:
    /// - flattening `Option<String>` to `""` for empty values
    /// - flattening `Option<f32>` (temperature) to `f32::NAN` for the
    ///   "no override" sentinel (prost encodes `float` without an Option;
    ///   NaN lets the client distinguish "missing" from "0.0")
    /// - dropping disk-only fields (version, created_at, last_compaction_offset,
    ///   corrupted)
    pub fn build_session_config_snapshot(
        &self,
        llm_availability: acowork_core::mqtt_proto::LlmAvailability,
    ) -> acowork_core::mqtt_proto::SessionConfig {
        let full = self.build_meta();
        acowork_core::mqtt_proto::SessionConfig {
            agent_id: full.agent_id,
            session_id: full.session_id,
            title: full.title.unwrap_or_default(),
            provider_id: full.provider.unwrap_or_default(),
            model_id: full.model.unwrap_or_default(),
            reasoning_effort: full.reasoning_effort.unwrap_or_default(),
            temperature: full.temperature.unwrap_or(f32::NAN),
            workspace_id: full.workspace_id.unwrap_or_default(),
            llm_availability: llm_availability as i32,
            context_window: full.context_window,
            account_id: full.account_id.unwrap_or_default(),
        }
    }

    /// Build a `SessionState` proto snapshot from the current in-memory state.
    ///
    /// ADR-043: carries only runtime telemetry (status, message_count,
    /// tokens, ratio, context_usage, updated_at). The runtime-only fields
    /// (status, ratio, context_usage) are read from the cached
    /// values updated by `update_runtime_state_cache()`.
    pub fn build_session_state_snapshot(&self) -> acowork_core::mqtt_proto::SessionState {
        let full = self.build_meta();
        let tokens = full.tokens.clone();
        let status = self
            .last_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let ratio = self
            .last_ratio
            .lock()
            .map(|r| *r)
            .unwrap_or(crate::token::counter::DEFAULT_RATIO);
        let context_usage = self
            .last_context_usage
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        acowork_core::mqtt_proto::SessionState {
            agent_id: full.agent_id,
            session_id: full.session_id,
            status,
            message_count: full.message_count,
            input_tokens: tokens.as_ref().map(|t| t.last_input).unwrap_or(0),
            output_tokens: tokens.as_ref().map(|t| t.last_output).unwrap_or(0),
            total_input_tokens: tokens.as_ref().map(|t| t.total_input).unwrap_or(0),
            total_output_tokens: tokens.as_ref().map(|t| t.total_output).unwrap_or(0),
            ratio,
            context_usage,
            updated_at: full.last_active_at,
            pending_intents: self
                .pending_intents()
                .into_iter()
                .map(|p| acowork_core::mqtt_proto::PendingIntent {
                    message_id: p.message_id,
                    from: p.from,
                    preview: p.preview,
                    from_chat: p.from_chat,
                })
                .collect(),
            background_shell_jobs: self
                .shell_jobs
                .lock()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .map(|mgr| mgr.list_running_proto(self.session_id()))
                })
                .unwrap_or_default(),
            background_subagent_jobs: self
                .subagent_jobs
                .lock()
                .ok()
                .and_then(|g| {
                    g.as_ref()
                        .map(|mgr| mgr.list_running_proto(self.session_id()))
                })
                .unwrap_or_default(),
        }
    }

    /// ADR-126: bind the agent shell-job registry and push SessionState when
    /// background jobs start/end (Desktop Pending Jobs strip).
    pub fn attach_shell_jobs(
        &self,
        jobs: std::sync::Arc<crate::tools::shell_jobs::ShellJobManager>,
    ) {
        if let Ok(mut guard) = self.shell_jobs.lock() {
            *guard = Some(std::sync::Arc::clone(&jobs));
        }
        let sid = self.session_id().to_string();
        let conv = self.clone();
        jobs.register_session_ui(&sid, move || {
            conv.notify_state_change();
        });
    }

    /// Subagent counterpart of [`Self::attach_shell_jobs`]: bind the registry
    /// and push `SessionState` when a job starts or ends, so the Desktop
    /// Pending strip appears while the job runs and clears when its notice
    /// lands. The job's result itself still travels as the injected notice row
    /// — this projection carries state, not content.
    pub fn attach_subagent_jobs(
        &self,
        jobs: std::sync::Arc<crate::tools::subagent::jobs::SubagentJobManager>,
    ) {
        if let Ok(mut guard) = self.subagent_jobs.lock() {
            *guard = Some(std::sync::Arc::clone(&jobs));
        }
        let sid = self.session_id().to_string();
        let conv = self.clone();
        jobs.register_session_ui(&sid, move || {
            conv.notify_state_change();
        });
    }

    /// Snapshot the current pending-intent queue (ADR-099, design 27 §5.5.5).
    pub fn pending_intents(&self) -> Vec<crate::agent::session_state::PendingIntent> {
        self.pending_intents
            .lock()
            .ok()
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    /// Record an intent routed into this session while it was busy. Dedups on
    /// `message_id` so a redelivered trigger never shows twice. Does not push
    /// the state change — the caller pairs it with
    /// [`Self::notify_state_change`] once.
    pub fn push_pending_intent(&self, intent: crate::agent::session_state::PendingIntent) {
        if let Ok(mut q) = self.pending_intents.lock()
            && !q.iter().any(|p| p.message_id == intent.message_id)
        {
            q.push(intent);
        }
    }

    /// Drop a pending-intent row once the session dequeues it to start a turn.
    /// Removes by `message_id`; a no-op when the id is not queued (e.g. the
    /// intent reached an idle session and was never recorded).
    pub fn remove_pending_intent(&self, message_id: &str) {
        if let Ok(mut q) = self.pending_intents.lock() {
            let before = q.len();
            q.retain(|p| p.message_id != message_id);
            // Only worth a push if a row actually left the queue.
            if q.len() != before {
                drop(q);
                self.notify_state_change();
            }
        }
    }

    /// Cache runtime-only fields from `SessionRuntimeSnapshot`.
    ///
    /// Called by `AgentLoopSession::emit_session_state()` after it updates
    /// the `SessionRuntimeSnapshot`. This allows `build_session_state_snapshot()`
    /// to produce a complete `SessionState` proto without needing the caller
    /// to pass in the runtime fields.
    pub fn update_runtime_state_cache(&self, status: &str, ratio: f64, context_usage: &str) {
        if let Ok(mut s) = self.last_status.lock() {
            *s = status.to_string();
        }
        if let Ok(mut r) = self.last_ratio.lock() {
            *r = ratio;
        }
        if let Ok(mut c) = self.last_context_usage.lock() {
            *c = context_usage.to_string();
        }
    }

    /// Cache per-section byte sizes from the most recent LLM call.
    ///
    /// ADR-067: called by `process_llm_response_usage` right after it
    /// computes `sections`, so the sections survive into the retained
    /// `session_state` snapshot. [`Self::update_runtime_state_cache`] is
    /// called by `emit_session_state` with a persisted-token-derived
    /// `ContextUsageInfo` that has no `ContextBuilder` and therefore no
    /// `sections` — that path re-merges the sections cached here.
    ///
    /// Stores the typed `Vec<ContextUsageSection>` directly so callers can
    /// recover the sections without paying the JSON serialize/deserialize
    /// round-trip on every LLM call.
    pub fn cache_context_usage_sections(&self, sections: Vec<ContextUsageSection>) {
        if let Ok(mut c) = self.last_context_usage_sections.lock() {
            *c = Some(sections);
        }
    }

    /// Read the most recently cached per-section byte sizes.
    ///
    /// ADR-067: used by `emit_session_state` to merge sections into the
    /// persisted-token-derived `ContextUsageInfo`. Returns `None` until
    /// the first LLM call has populated the cache.
    pub fn last_context_usage_sections(&self) -> Option<Vec<ContextUsageSection>> {
        self.last_context_usage_sections
            .lock()
            .ok()
            .and_then(|s| s.clone())
    }

    /// Notify the config relay of a config field change.
    ///
    /// Builds a `SessionConfig` snapshot and sends it through
    /// `config_change_tx`. Called by config mutators after `write_meta()`.
    pub fn notify_config_change(&self) {
        let _ = self.config_change_tx.send(ConfigChange {
            snapshot: self.build_session_config_snapshot(
                acowork_core::mqtt_proto::LlmAvailability::Unspecified,
            ),
        });
    }

    /// Notify the state relay of a runtime state change.
    ///
    /// Builds a `SessionState` snapshot and sends it through
    /// `state_change_tx`. Called by state mutators (message_count, tokens)
    /// and by `emit_session_state()` (status, ratio, context_usage).
    pub fn notify_state_change(&self) {
        let _ = self.state_change_tx.send(StateChange {
            snapshot: self.build_session_state_snapshot(),
        });
    }

    /// Write the current in-memory state to the per-session meta file.
    ///
    /// Also updates `last_meta_write` timestamp for cooldown tracking.
    ///
    /// # Deleted-session guard
    ///
    /// If the session's JSONL file no longer exists, the session has been
    /// deleted (or pruned) and the meta file must NOT be re-created. Without
    /// this guard, a detached tail-distillation task holding the last
    /// `Arc<ConversationSession>` would re-write the meta file *after*
    /// `SessionManager::delete_session` removed it, leaving an orphaned meta
    /// entry that the next startup scan treats as the "latest" session —
    /// which then fails to resume because its JSONL is gone.
    fn write_meta(&self) {
        if !self.session_file_path.exists() {
            return;
        }
        let meta = self.build_meta();
        if let Err(e) = write_session_meta(&self.conversations_dir, &meta) {
            tracing::warn!(
                session_id = %self.session_id,
                error = %e,
                "Failed to write session meta file"
            );
        }
        if let Ok(mut last) = self.last_meta_write.lock() {
            *last = Instant::now();
        }
    }

    /// Create a new session with optional initial metadata.
    ///
    /// Creates a pure JSONL file (no metadata header — see ADR-024) and
    /// writes the initial session metadata through the active meta store
    /// (ADR-082 §4 step 3: SQLite).
    ///
    /// Returns `(session, meta_change_rx)` where `meta_change_rx` is the
    /// receiver side of the meta-change notification channel — the caller
    /// (typically the session_task) consumes it to forward
    /// `ChunkEvent::SessionMetaChanged` events to MQTT. If the caller does
    /// not need meta-change notifications, drop the receiver.
    pub fn new(
        work_dir: &Path,
        session_id: &str,
        config: SessionConfig,
        max_sessions: usize,
        committed_lines: Arc<AtomicUsize>,
    ) -> Result<(
        Self,
        mpsc::UnboundedReceiver<ConfigChange>,
        mpsc::UnboundedReceiver<StateChange>,
    )> {
        let conversations_dir = work_dir.join("conversations");
        std::fs::create_dir_all(&conversations_dir)?;

        let file_path = conversations_dir.join(format!("{}.jsonl", session_id));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(true)
            .open(&file_path)?;

        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // ADR-024: shared `last_compaction_offset` between writer and
        // session. Brand-new session starts with `None` — no compaction
        // has occurred yet.
        let last_compaction_offset = Arc::new(std::sync::Mutex::new(None));

        // The truncate above emptied the file; drop any stale index a
        // previous holder of this path (e.g. an older session with the same
        // id) registered.
        reset_log_index(&file_path);
        let log = log_index_for(&file_path);

        // ADR-106 D4: a brand-new session starts a brand-new round index too — the
        // truncate above invalidated every coordinate a previous holder of this
        // path may have recorded, and a stale side table would project the wrong
        // lines.
        let rounds_path = crate::rounds::rounds_path(&conversations_dir, session_id);
        let _ = std::fs::remove_file(&rounds_path);
        let active_round = Arc::new(Mutex::new(crate::rounds::ActiveRound::default()));

        // ADR-024: no JSONL header — file starts at line 0.
        let (tx, rx) = mpsc::unbounded_channel::<WriterCommand>();
        let writer = ConversationWriter::new(
            file,
            rx,
            last_compaction_offset.clone(),
            committed_lines,
            file_path.clone(),
            log,
            rounds_path.clone(),
            Arc::clone(&active_round),
        );
        std::thread::spawn(move || writer.run());

        // Meta-change notification channel. The receiver is consumed by the
        // session_task's relay task (see `session_task.rs::spawn_meta_relay`).
        // We create it here so callers of `ConversationSession::new` can
        // extract it before handing ownership to the session_task.
        // Config + state change notification channels (ADR-043).
        // The receivers are consumed by the session_task's relay tasks
        // (see `subsystems.rs::spawn_config_change_relay` and
        // `spawn_state_change_relay`). We create them here so callers of
        // `ConversationSession::new` can extract them before handing
        // ownership to the session_task.
        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigChange>();
        let (state_tx, state_rx) = mpsc::unbounded_channel::<StateChange>();

        let session = Self {
            session_id: session_id.to_string(),
            agent_id: config.agent_id,
            created_at: now.clone(),
            current_title: std::sync::Mutex::new(None),
            // A brand-new session has no title and no author yet; the
            // automatic path claims it on the first turn.
            title_source: std::sync::Mutex::new(None),
            workspace_id: std::sync::Mutex::new(config.workspace_id),
            model: std::sync::Mutex::new(config.model),
            provider: std::sync::Mutex::new(config.provider),
            account_id: std::sync::Mutex::new(None),
            reasoning_effort: std::sync::Mutex::new(None),
            temperature: std::sync::Mutex::new(None),
            context_window: std::sync::Mutex::new(None),
            todos: std::sync::Mutex::new(None),
            tool_policy: std::sync::Mutex::new(None),
            initiator: std::sync::Mutex::new(None),
            visibility: std::sync::Mutex::new(None),
            chat_session_id: std::sync::Mutex::new(None),
            aware_users: std::sync::Mutex::new(Vec::new()),
            interveners: std::sync::Mutex::new(Vec::new()),
            tokens: std::sync::Mutex::new(None),
            model_usage: std::sync::Mutex::new(None),
            llm_call_counter: std::sync::Mutex::new(None),
            perf: std::sync::Mutex::new(None),
            model_ratio: std::sync::Mutex::new(None),
            message_count: AtomicU64::new(0),
            records: Arc::new(Mutex::new(RecordTracker::new())),
            last_meta_write: std::sync::Mutex::new(Instant::now()),
            sender: tx,
            session_file_path: file_path,
            conversations_dir: conversations_dir.clone(),
            rounds_path,
            round_stamp: std::sync::Mutex::new(None),
            active_round,
            config_change_tx: config_tx,
            state_change_tx: state_tx,
            config_version: AtomicU64::new(0),
            last_status: std::sync::Mutex::new(String::new()),
            last_ratio: std::sync::Mutex::new(crate::token::counter::DEFAULT_RATIO),
            last_context_usage: std::sync::Mutex::new(String::new()),
            pending_intents: std::sync::Mutex::new(Vec::new()),
            shell_jobs: std::sync::Mutex::new(None),
            subagent_jobs: std::sync::Mutex::new(None),
            last_context_usage_sections: std::sync::Mutex::new(None),
            last_compaction_offset,
            meta_owner: true,
        };

        // ADR-082 §4 step 3: write the initial meta row through the
        // active store (SQLite). Replaces the legacy per-session JSON file.
        session.write_meta();

        // Enforce max-sessions limit: prune the oldest sessions if the
        // limit now exceeds the configured threshold.
        if max_sessions > 0 {
            prune_excess_sessions(&conversations_dir, max_sessions);
        }

        Ok((session, config_rx, state_rx))
    }

    /// Resume an existing session.
    ///
    /// Opens the existing JSONL file in append mode, reads metadata from the
    /// active meta store (ADR-082 §4 step 3: SQLite), and starts the
    /// background writer thread.
    ///
    /// Returns `(session, meta_change_rx)` — see [`Self::new`] for the
    /// semantics of the meta-change receiver.
    pub fn resume(
        work_dir: &Path,
        session_id: &str,
        committed_lines: Arc<AtomicUsize>,
    ) -> Result<(
        Self,
        mpsc::UnboundedReceiver<ConfigChange>,
        mpsc::UnboundedReceiver<StateChange>,
    )> {
        let conversations_dir = work_dir.join("conversations");
        let file_path = conversations_dir.join(format!("{}.jsonl", session_id));

        // §9 open calibration: the one allowed full pass per session per
        // process — reconciles the log index, strips a legacy v1 header
        // line, and truncates an unterminated tail left by a crash. It
        // runs BEFORE the writer takes the file handle because on Windows
        // the header-strip rename cannot replace a file with open handles.
        //
        // Initialize committed_lines to the actual number of existing lines
        // in the JSONL file. Without this, the counter stays at 0 (the
        // value passed by callers like `SessionManager::open`), which causes
        // the delivery cursor (ADR-025) to be reset to {0, 0} during
        // full-load — and the first incremental poll re-delivers all
        // historical messages.
        // A calibration failure is a hard open error, not a silent 0: swallowing
        // it would (a) skip the crash-tail repair, letting the next append glue
        // onto a torn line, and (b) reset the ADR-025 delivery cursor to {0, 0},
        // redelivering all history on the first incremental poll. `resume`
        // already returns `Result`, so fail the open rather than mis-initialize.
        let existing_lines = calibrate_open(&file_path)?;
        committed_lines.store(existing_lines, Ordering::Relaxed);

        // ADR-106 D4: bring the round side table in line with the transcript we just
        // calibrated — rebuild it once if it is absent, and close any round a crash
        // left open. Runs while the log index is warm (the calibration above built
        // it) and before the writer starts appending, so a rebuilt coordinate can
        // never be stale by the time the first new entry lands.
        let rounds_path = crate::rounds::rounds_path(&conversations_dir, session_id);
        crate::rounds::repair_on_open(&rounds_path, &file_path);

        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file_path)?;

        // ADR-024: read metadata from per-session meta file.
        let meta = read_session_meta(&conversations_dir, session_id).map_err(|e| {
            std::io::Error::new(e.kind(), format!("Failed to read session meta: {}", e))
        })?;

        // ADR-024: restore the absolute byte offset of the most recent
        // compaction marker from meta, so the next restore (or any code
        // path that reads `build_meta()` immediately) sees the persisted
        // value instead of starting from `None`.
        let last_compaction_offset = Arc::new(std::sync::Mutex::new(meta.last_compaction_offset));

        let active_round = Arc::new(Mutex::new(crate::rounds::ActiveRound::default()));

        let (tx, rx) = mpsc::unbounded_channel::<WriterCommand>();
        let writer = ConversationWriter::new(
            file,
            rx,
            last_compaction_offset.clone(),
            committed_lines,
            file_path.clone(),
            log_index_for(&file_path),
            rounds_path.clone(),
            Arc::clone(&active_round),
        );
        std::thread::spawn(move || writer.run());

        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigChange>();
        let (state_tx, state_rx) = mpsc::unbounded_channel::<StateChange>();

        // Seed the live record tracker from the log's tail: a session that
        // resumes with an explore run still open must report THAT run's
        // identity for the rows it appends next, or the surface would open a
        // second block for a run it already has.
        let records = seed_record_tracker(&file_path);

        Ok((
            Self {
                session_id: session_id.to_string(),
                agent_id: meta.agent_id,
                created_at: meta.created_at,
                current_title: std::sync::Mutex::new(meta.title.clone()),
                // Seed the author from disk: a session a human renamed keeps
                // that fact across the restart, so the automatic title call
                // cannot claim it back.
                title_source: std::sync::Mutex::new(meta.title_source),
                workspace_id: std::sync::Mutex::new(meta.workspace_id),
                model: std::sync::Mutex::new(meta.model),
                provider: std::sync::Mutex::new(meta.provider),
                account_id: std::sync::Mutex::new(meta.account_id),
                reasoning_effort: std::sync::Mutex::new(meta.reasoning_effort),
                temperature: std::sync::Mutex::new(meta.temperature),
                context_window: std::sync::Mutex::new(meta.context_window),
                todos: std::sync::Mutex::new(meta.todos),
                tool_policy: std::sync::Mutex::new(meta.tool_policy.clone()),
                initiator: std::sync::Mutex::new(meta.initiator),
                visibility: std::sync::Mutex::new(meta.visibility),
                chat_session_id: std::sync::Mutex::new(meta.chat_session_id.clone()),
                aware_users: std::sync::Mutex::new(meta.aware_users.clone()),
                interveners: std::sync::Mutex::new(meta.interveners.clone()),
                tokens: std::sync::Mutex::new(meta.tokens.clone()),
                model_usage: std::sync::Mutex::new(meta.model_usage.clone()),
                llm_call_counter: std::sync::Mutex::new(meta.llm_call_counter),
                perf: std::sync::Mutex::new(meta.perf.clone()),
                model_ratio: std::sync::Mutex::new(meta.model_ratio),
                message_count: AtomicU64::new(meta.message_count),
                records: Arc::new(Mutex::new(records)),
                last_meta_write: std::sync::Mutex::new(Instant::now()),
                sender: tx,
                session_file_path: file_path,
                conversations_dir,
                rounds_path,
                round_stamp: std::sync::Mutex::new(None),
                active_round,
                config_change_tx: config_tx,
                state_change_tx: state_tx,
                config_version: AtomicU64::new(0),
                last_status: std::sync::Mutex::new(String::new()),
                last_ratio: std::sync::Mutex::new(crate::token::counter::DEFAULT_RATIO),
                last_context_usage: std::sync::Mutex::new(String::new()),
                pending_intents: std::sync::Mutex::new(Vec::new()),
                shell_jobs: std::sync::Mutex::new(None),
                subagent_jobs: std::sync::Mutex::new(None),
                last_context_usage_sections: std::sync::Mutex::new(None),
                last_compaction_offset,
                meta_owner: true,
            },
            config_rx,
            state_rx,
        ))
    }

    /// Append a message to the conversation.
    ///
    /// This is non-blocking: the message is sent via channel to the
    /// background writer thread.
    pub fn append_message(&self, role: &str, content: &str, metadata: Option<serde_json::Value>) {
        self.append_message_with_id(role, content, metadata, None);
    }

    /// Append an *internal* runtime message (e.g. the output-budget nudge).
    ///
    /// Stored in JSONL with `metadata.internal = true` so readers recognize it
    /// via [`ConversationEntry::is_internal`]. It is deliberately **not**
    /// broadcast over MQTT (only [`SessionCore::flush_streaming_line`] emits
    /// `ChunkEvent::RecordComplete`), so the live UI never sees it.
    pub fn append_internal_message(&self, role: &str, content: &str) {
        let mut meta = serde_json::Map::new();
        meta.insert(META_KEY_INTERNAL.to_string(), serde_json::Value::Bool(true));
        self.append_message(role, content, Some(serde_json::Value::Object(meta)));
    }

    /// Fold one row into the live record tracker and report its block identity.
    ///
    /// **The rule this function exists to keep:** every row that reaches the log
    /// goes through here, in append order, BEFORE it is handed to the writer.
    /// The tracker is an in-memory copy of a fact the log owns, and it stays
    /// honest only because both appending paths — [`Self::append_message_with_id`]
    /// and [`Self::append_compaction`] — call this, and because `WriterCommand`
    /// has no truncate/rewrite variant (the log is append-only). A new append
    /// path that skips this call would let the live stream disagree with the
    /// page projection about where a block ends, which is the defect class this
    /// whole mechanism removes. Route it through here instead.
    fn observe_record(&self, entry: &ConversationEntry) -> AppendedRow {
        let identity = match self.records.lock() {
            Ok(mut t) => t.observe(entry),
            // A poisoned tracker must not fail an append (the row is still
            // going to the log): degrade to "this row is its own closed record",
            // which is the page projection's value for a barrier row.
            Err(_) => RecordIdentity {
                block_id: entry.id.clone(),
                open: false,
            },
        };
        AppendedRow {
            identity,
            ts: entry.ts.clone(),
        }
    }

    /// Append a message with an explicit ID.
    ///
    /// When `id` is `Some`, the entry is stored with that ID instead of
    /// generating a new UUID. This is used for user messages where the
    /// frontend generates a deterministic ID (`msg-{uuid}`) and sends it
    /// via `message_id` — the backend stores it as-is so the frontend
    /// can deduplicate by ID when polling session messages.
    ///
    /// Returns the row's [`AppendedRow`]: its block identity and its own `ts` —
    /// the source of truth for where the row sits and which block it belongs to,
    /// so a live `record_complete` can carry both and a surface never has to
    /// reconstruct either from array positions or from its own clock. Callers
    /// that do not publish live (internal rows, user rows) may ignore it.
    pub fn append_message_with_id(
        &self,
        role: &str,
        content: &str,
        metadata: Option<serde_json::Value>,
        id: Option<String>,
    ) -> AppendedRow {
        let metadata = self.stamp_active_round(metadata);
        let entry = ConversationEntry {
            id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            role: role.to_string(),
            content: content.to_string(),
            metadata,
            kind: None,
        };
        let record = self.observe_record(&entry);
        if let Err(e) = self.sender.send(WriterCommand::AppendEntry(entry)) {
            tracing::error!("Failed to send message to conversation writer: {}", e);
        }
        // Update message count and write meta so the frontend sees the latest
        // active-at timestamp without a directory scan.
        self.message_count.fetch_add(1, Ordering::Relaxed);
        // ADR-024: throttle meta writes on the high-frequency append path.
        // ADR-043: Always send a state change notification even when the meta
        // file write is skipped, so the relay always has the latest in-memory
        // snapshot. This ensures that a workspace_id / reasoning_effort /
        // temperature change made during streaming (via update_workspace_id /
        // update_reasoning_effort / update_temperature) is reflected in the
        // next MQTT publish even if the caller's write_meta() reset the
        // cooldown timer, without having to wait for the cooldown to fully
        // elapse.
        if let Ok(last) = self.last_meta_write.lock()
            && last.elapsed().as_millis() < META_WRITE_COOLDOWN_MS as u128
        {
            // Meta file write skipped (cooldown active), but still notify
            // the relay with the latest in-memory snapshot.
            self.notify_state_change();
            return record;
        }
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown
        // (same cadence as the meta write itself, so we never publish more
        // often than we persist).
        self.notify_state_change();
        record
    }

    // ── ADR-106 D2/D4: round boundaries ─────────────────────────────────────

    /// Stamp the entry currently being written with the active round, if any.
    ///
    /// This is the single funnel that gives a round its identity in the log: D2
    /// forbids inferring a round from message ordering, so membership is explicit
    /// metadata on the entry itself. Written only while a turn is active — rows
    /// produced outside a turn (session-init rows, injected todo rounds, compaction
    /// markers) carry no stamp and therefore belong to no round.
    fn stamp_active_round(
        &self,
        metadata: Option<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        let round_id = match self.round_stamp.lock() {
            Ok(guard) => match guard.as_ref() {
                Some(id) => id.clone(),
                None => return metadata,
            },
            Err(_) => return metadata,
        };
        let mut meta = match metadata {
            Some(serde_json::Value::Object(map)) => map,
            // A round id is an object member; a non-object metadata payload cannot
            // carry one without changing shape for existing readers. Dropping the
            // stamp only costs that entry its round membership, which is the
            // degrade-don't-break behaviour the side table is specified for.
            Some(other) => {
                tracing::debug!(
                    round_id = %round_id,
                    metadata = %other,
                    "rounds index: non-object metadata, entry left unstamped"
                );
                return Some(other);
            }
            None => serde_json::Map::new(),
        };
        meta.insert(
            crate::rounds::META_KEY_ROUND_ID.to_string(),
            serde_json::Value::String(round_id),
        );
        Some(serde_json::Value::Object(meta))
    }

    /// Open a round (or continue the one already open).
    ///
    /// Calling this with the id the writer already holds is the continuation case
    /// (D2): the round keeps its recorded user coordinate, so the answering turn's
    /// reply lands in the same block instead of opening a second one. Any other id
    /// arms a new round; the writer closes the round it was tracking when the first
    /// newly-stamped entry arrives, which is what keeps a pre-empted round from
    /// looking open forever.
    pub fn begin_round(&self, round_id: &str) {
        if round_id.is_empty() {
            return;
        }
        if let Ok(mut stamp) = self.round_stamp.lock() {
            *stamp = Some(round_id.to_string());
        }
    }

    /// Record a round in the side table before anything can reference it (ADR-106
    /// D3/D4).
    ///
    /// Must be called **before** the Chat's `execution_round` row for this round is
    /// written: that row is what makes the block visible, and the block's read is
    /// triggered by it, so index-then-reference is the only order in which a reader
    /// can never see a round the projection cannot answer. A read of an announced but
    /// empty round says `pending` (D9), which the surface re-reads — the alternative,
    /// `not found`, is cached as the block's permanent content (D5) and reported a
    /// finished run as "no longer available".
    ///
    /// Blocking on the writer's reply is deliberate: "visible only if answerable" is a
    /// durability claim about the line, not about the enqueue. The cost is one fold of
    /// a small side table plus one append per turn.
    pub fn announce_round(&self, round_id: &str) {
        if round_id.is_empty() {
            return;
        }
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if let Err(e) = self.sender.send(WriterCommand::AnnounceRound {
            round_id: round_id.to_string(),
            done: done_tx,
        }) {
            tracing::warn!(
                round_id = %round_id,
                error = %e,
                "rounds index: writer gone, round not announced (block may read as a hole until the first row lands)"
            );
            return;
        }
        // The writer always replies, even when the append fails, so this cannot
        // deadlock. Blocking a std channel from an async task is safe (the same
        // handshake `append_compaction_event` uses).
        if done_rx.recv().is_err() {
            tracing::warn!(
                round_id = %round_id,
                "rounds index: writer dropped its announce reply"
            );
        }
    }

    /// Close the active round with its outcome.
    ///
    /// Terminal: the snapshot is enqueued behind every entry the round produced
    /// (writer channel FIFO), and the stamp is released so later rows are unstamped.
    /// `card` is the card the round is parked on, when it ended by waiting.
    pub fn end_round(&self, status: &str, card: Option<serde_json::Value>) {
        self.publish_round(status, card, true);
    }

    /// Publish the round's current state without closing it.
    ///
    /// Used when a turn ends in `waiting`: the round stays open (its answer continues
    /// it), but the card it is blocked on has to be visible to the chat now — a
    /// blocked round whose card never renders is the failure ADR-100 was written
    /// about. Non-terminal records are exactly what the projection cache must NOT
    /// hold (D5), which is why `terminal` is explicit here.
    ///
    /// The stamp is released like [`Self::end_round`]: rows written outside a turn
    /// must never move a round's coordinates. A continuation re-arms it via
    /// [`Self::begin_round`].
    pub fn snapshot_round(&self, status: &str, card: Option<serde_json::Value>) {
        self.publish_round(status, card, false);
    }

    /// Publish the round's state and KEEP the round open.
    ///
    /// Unlike [`Self::snapshot_round`] this does not consume the stamp: the fact
    /// being published (ADR-106 D8 — the card a turn is blocking on, or the fact
    /// that its interaction was resolved) happens *inside* a live turn, and every
    /// row the turn still produces belongs to the same round. Taking the stamp
    /// here would un-stamp them and the writer would refuse the snapshot as one
    /// "for a round it does not hold".
    ///
    /// Non-terminal by construction, so the projection never caches it (D5) and a
    /// reader always folds the live state. Pass `Some(Value::Null)` as the card to
    /// say there is nothing pending anymore.
    ///
    /// Returns the round the snapshot was written for, so the caller can ring the
    /// doorbell for exactly that round. `None` means no round was armed and nothing
    /// was written — there is then nothing for a reader to re-read either. The
    /// round comes back from the STAMP, not from [`Self::active_round_id`]: the
    /// stamp is armed synchronously by `begin_round`, while the writer's tracking
    /// only learns the round when it processes that round's first row, which a
    /// card opening early in a turn can precede.
    pub fn note_round_state(
        &self,
        status: &str,
        card: Option<serde_json::Value>,
    ) -> Option<String> {
        let guard = self.round_stamp.lock().ok()?;
        let round_id = guard.as_ref()?.clone();
        self.enqueue_round_snapshot(round_id.clone(), status, card, false);
        Some(round_id)
    }

    /// The round the session is currently on, if a turn is active.
    ///
    /// Read from the writer's own tracking rather than from the stamp, so it
    /// survives the turn loop being rebuilt: a continuation asks "which round am I
    /// answering?" and must get the round whose coordinates the writer holds.
    pub fn active_round_id(&self) -> Option<String> {
        let guard = self.active_round.lock().ok()?;
        guard.round_id().map(|s| s.to_string())
    }

    /// Path of the session's round side table (ADR-106 D4).
    ///
    /// The canonical transcript is [`Self::session_path`]; the side table sits next to
    /// it and is what the projection endpoint reads.
    pub fn rounds_index_path(&self) -> &Path {
        &self.rounds_path
    }

    /// Take the stamp and enqueue the round snapshot it names.
    fn publish_round(&self, status: &str, card: Option<serde_json::Value>, terminal: bool) {
        let round_id = match self.round_stamp.lock() {
            Ok(mut guard) => match guard.take() {
                Some(id) => id,
                None => return,
            },
            Err(_) => return,
        };
        self.enqueue_round_snapshot(round_id, status, card, terminal);
    }

    /// Hand a finished snapshot to the round side table's single writer.
    fn enqueue_round_snapshot(
        &self,
        round_id: String,
        status: &str,
        card: Option<serde_json::Value>,
        terminal: bool,
    ) {
        if let Err(e) = self.sender.send(WriterCommand::RoundSnapshot {
            round_id: round_id.clone(),
            terminal,
            status: Some(status.to_string()),
            card,
        }) {
            tracing::warn!(
                round_id = %round_id,
                error = %e,
                "rounds index: writer gone, round outcome not recorded"
            );
        }
    }

    /// Append a compaction event to the JSONL.
    ///
    /// Used by [`AgentLoop::compact_history_if_needed`] after a successful
    /// LLM-driven compaction to mark the boundary between compacted and
    /// surviving messages. The session restorer uses the most recent such
    /// event to determine the replay window.
    ///
    /// Synchronous: blocks until the writer has seeked, written the entry,
    /// and updated the shared `last_compaction_offset` Arc. Compaction is
    /// rare (only at 80%+ context pressure), so the blocking cost is
    /// negligible, but the guarantee is required so the very next
    /// `write_meta()` reads a fresh `last_compaction_offset` instead of
    /// racing the writer thread (which would otherwise persist `None` and
    /// force the next restore to fall back to the O(N) rposition scan).
    ///
    /// The entry's `role` is set to `"system"` so legacy v1 readers (and any
    /// frontend that ignores `kind`) treat it as a benign system note.
    pub fn append_compaction_event(&self, summary: &str, meta: CompactionEventMeta) {
        let metadata_value = serde_json::to_value(&meta).ok();
        let entry = ConversationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            role: "system".to_string(),
            content: summary.to_string(),
            metadata: metadata_value,
            kind: Some(ENTRY_KIND_COMPACTION.to_string()),
        };
        // A compaction row is a Barrier in the reader's transcript, so it must
        // close the open run in the live tracker too — this row reaches the log
        // through its own writer command, not `append_message_with_id`, and the
        // live stream and the page must agree about where a block ends.
        drop(self.observe_record(&entry));
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if let Err(e) = self.sender.send(WriterCommand::AppendCompactionEntry {
            entry,
            done: done_tx,
        }) {
            tracing::error!(
                "Failed to send compaction event to conversation writer: {}",
                e
            );
            return;
        }
        // Block until the writer has flushed the entry + updated the shared
        // `last_compaction_offset`. The writer always sends on `done` (even
        // on write failure) so this cannot deadlock under normal conditions.
        // A std `sync_channel(0)` `recv` is safe to block on from any context
        // — including inside an async tokio task — unlike
        // `tokio::sync::oneshot::blocking_recv` which panics when invoked
        // from within a tokio runtime.
        match done_rx.recv() {
            Ok(()) => {}
            Err(e) => tracing::error!(
                "Compaction writer dropped its done channel before reply: {}",
                e
            ),
        }

        // ADR-024 / ADR-060 v2 §5.4: persist the freshly-recorded
        // `last_compaction_offset` to meta.json **now**. The writer has
        // already updated the shared Arc (synchronously, via the handshake
        // above); the next `write_meta()` on the high-frequency append path
        // (`append_message_with_id`) may be suppressed by the 3 s cooldown,
        // so relying on it would leave meta.json with `None` and force the
        // next restore to fall back to the O(N) rposition scan — or worse,
        // lose the injected todo round entirely. Compaction is rare, so the
        // extra meta write here is negligible.
        self.write_meta();
    }

    /// Append the branch-index projection row (ADR-129).
    ///
    /// The row is an **anchor**, not content: it carries
    /// `metadata.keep_from_offset` — the byte offset of the first trunk row — so
    /// the restorer replays the trunk instead of the whole history. That is why
    /// it is written through a synchronous handshake (the caller then rebuilds
    /// the in-memory history and must be looking at the same file state) and why
    /// it never becomes the compaction anchor.
    ///
    /// Written as `role="system"` + `metadata.internal=true`: the transcript
    /// surfaces filter it, so the user's chat does not grow an unexplained clock
    /// row every time history is archived.
     /// Archive hand-off: the log keeps only what comes after `from_offset`.
    ///
    /// Called at the commit, once the branch artifacts are durable, so the
    /// archived rows exist in exactly one place.
    pub fn truncate_front(&self, from_offset: u64) {
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if self
            .sender
            .send(WriterCommand::TruncateFront { from_offset, done: done_tx })
            .is_err()
        {
            tracing::error!("archive: writer gone, log not truncated");
            return;
        }
        let _ = done_rx.recv();
    }

    /// ADR-060 v2 §5.4: synchronous flush — block until all previously
    /// enqueued `AppendEntry` commands (including any `tool_call` /
    /// `tool_result` rows appended via `append_message_with_id`) have been
    /// physically written to the JSONL file.
    ///
    /// The compact-and-inject path calls this AFTER
    /// `append_compaction_event` to guarantee the synthetic rows
    /// appended for the injected todo_write round are durable on disk
    /// before `compact_history_if_needed` returns. Without it, a process
    /// restart immediately after compaction would race the writer thread
    /// and the restorer would lose the round (it lands before the
    /// compaction marker in the JSONL).
    pub async fn flush_pending(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel::<()>();
        if let Err(e) = self.sender.send(WriterCommand::Flush { done: tx }) {
            return Err(crate::error::RuntimeError::Io(std::io::Error::other(
                format!("flush send failed: {e}"),
            )));
        }
        let _ = rx.await;
        Ok(())
    }

    /// Synchronous FIFO barrier: block until the writer has processed every
    /// command enqueued before this call, so any `RoundSnapshot` handed to it is
    /// durable on the round side table when this returns.
    ///
    /// The round doorbell (`publish_round_state`) is synchronous and rides the
    /// chunk channel, which the writer cannot order against; it calls this before
    /// ringing so the Chat is never told to re-read a round record that has not
    /// landed. Safe to block on from any context (async task or not) — see
    /// [`WriterCommand::SyncBarrier`].
    pub fn flush_now(&self) {
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(0);
        if self
            .sender
            .send(WriterCommand::SyncBarrier { done: done_tx })
            .is_err()
        {
            // Writer gone: there is no thread left to drain, and the interval
            // backstop is the only remaining path. Saying so is cheaper than
            // pretending the barrier held.
            tracing::debug!("rounds index: writer gone, sync barrier skipped");
            return;
        }
        // Ignore a recv error: it only fires if the writer dropped `done`
        // without replying (panicked mid-command); the doorbell is still worth
        // ringing in that case.
        let _ = done_rx.recv();
    }

    /// Return the session ID.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Return the agent ID.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Return the current persisted session title, if any.
    pub fn title(&self) -> Option<String> {
        self.current_title.lock().ok().and_then(|t| t.clone())
    }

    /// Return the path to the JSONL session file.
    ///
    /// Used by session-level episode distillation on close.
    pub fn session_path(&self) -> &Path {
        &self.session_file_path
    }

    /// Return the conversations directory this session belongs to.
    ///
    /// It is the key to every Runtime-side sidecar store (session meta,
    /// conversation index, working-time ledger): they all live in the one
    /// `private.sqlite` under it (ADR-082 §4).
    pub fn conversations_dir(&self) -> &Path {
        &self.conversations_dir
    }

    /// Close the session.
    ///
    /// Sends a Shutdown command to the writer thread and waits for
    /// it to flush and finish.
    pub async fn close(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel::<()>();
        if let Err(e) = self.sender.send(WriterCommand::Shutdown(tx)) {
            tracing::error!("Failed to send shutdown to conversation writer: {}", e);
            return Err(crate::error::RuntimeError::Io(std::io::Error::other(
                format!("shutdown send failed: {}", e),
            )));
        }
        let _ = rx.await;
        Ok(())
    }

    /// Who authored the current title — `User` once a human renamed the
    /// session, `Generated` otherwise (including "no title yet").
    ///
    /// Reads the in-memory mirror of `SessionMeta::title_source`; the
    /// absent case resolves to `Generated` exactly like the on-disk default
    /// (`SessionMeta::effective_title_source`), so both sides of a restart
    /// answer the same question the same way.
    pub fn title_source(&self) -> TitleSource {
        self.title_source
            .lock()
            .ok()
            .and_then(|s| *s)
            .unwrap_or(TitleSource::Generated)
    }

    /// Write `title` / `title_source` into memory only.
    ///
    /// Returns `true` when the in-memory state actually changed, so callers
    /// that batch several fields (e.g. [`Self::apply_config`]) can persist
    /// once at the end. Never touches disk and never notifies by itself.
    fn store_title(&self, title: &str, source: TitleSource) -> bool {
        let truncated = crate::prompt::truncate_title_for_display(title);
        let mut changed = false;
        if let Ok(mut current) = self.current_title.lock()
            && current.as_deref() != Some(truncated.as_str())
        {
            *current = Some(truncated);
            changed = true;
        }
        if let Ok(mut slot) = self.title_source.lock()
            && *slot != Some(source)
        {
            *slot = Some(source);
            changed = true;
        }
        changed
    }

    /// Split of the two title writers, persistence side.
    fn persist_title_write(&self) {
        // ADR-024: write the whole meta row instead of rewrite_metadata +
        // update_index_entry, then let the relays push the new config.
        self.write_meta();
        self.notify_config_change();
    }

    /// Persist a title produced by the **automatic** title-generation call.
    ///
    /// Two refusals, both deliberate, and both are what keeps a human rename
    /// from being undone by the next turn:
    ///
    /// * a title already exists — the automatic path titles a session once,
    ///   from its first user turn, and never re-titles it;
    /// * the title is [`TitleSource::User`] — a human renamed the session, so
    ///   the automatic path is closed to it for good (this is the durable
    ///   half: the author is on disk, not inferred from ordering).
    ///
    /// Returns `true` only when the title was written. A `false` here is
    /// normal, not an error: the caller just drops the candidate.
    pub fn set_generated_title(&self, title: &str) -> bool {
        if self.title().is_some() || self.title_source() == TitleSource::User {
            return false;
        }
        if !self.store_title(title, TitleSource::Generated) {
            return false;
        }
        self.persist_title_write();
        tracing::info!(session_id = %self.session_id, "Session title generated");
        true
    }

    /// Persist a title a **human** typed (rename, or `PUT …/config {title}`).
    ///
    /// Always wins over an existing title, whatever its author — that is the
    /// whole point of a rename — and stamps the author as `User` so the
    /// automatic path cannot reclaim the field later.
    ///
    /// Returns `true` if anything was written (title or author changed).
    pub fn set_user_title(&self, title: &str) -> bool {
        if !self.store_title(title, TitleSource::User) {
            return false;
        }
        self.persist_title_write();
        tracing::info!(session_id = %self.session_id, title = %title, "Session title renamed by user");
        true
    }

    /// Persist the per-session workspace selection to the meta file.
    ///
    /// The authoritative workspace_id is stored in [`SessionCore`];
    /// this method only persists to disk.
    pub fn update_workspace_id(&self, workspace_id: &str) {
        // Update in-memory state FIRST so that subsequent metadata updates
        // (e.g. set_title via first user message) don't lose workspace_id.
        if let Ok(mut w) = self.workspace_id.lock() {
            *w = Some(workspace_id.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            workspace_id = %workspace_id,
            "Session workspace_id persisted to meta file + config_change_tx notified"
        );
    }

    /// Return the persisted workspace_id, if any.
    pub fn workspace_id(&self) -> Option<String> {
        self.workspace_id.lock().ok().and_then(|w| w.clone())
    }

    /// Return the persisted model, if any (ADR-012).
    pub fn model(&self) -> Option<String> {
        self.model.lock().ok().and_then(|m| m.clone())
    }

    /// Return the persisted provider, if any (ADR-012).
    pub fn provider(&self) -> Option<String> {
        self.provider.lock().ok().and_then(|p| p.clone())
    }

    /// Return the persisted account selection, if any (multi-account, ADR-012).
    pub fn account_id(&self) -> Option<String> {
        self.account_id.lock().ok().and_then(|a| a.clone())
    }

    /// Persist the per-session model and provider selection to meta file (ADR-012).
    ///
    /// Does NOT mutate the in-memory `SessionState` — the caller is
    /// responsible for keeping the two in sync.
    pub fn update_model_provider(&self, model: &str, provider: Option<&str>) {
        // Update in-memory state FIRST so that subsequent metadata updates
        // (e.g. set_title via first user message) don't lose model/provider.
        if let Ok(mut m) = self.model.lock() {
            *m = Some(model.to_string());
        }
        if let Ok(mut p) = self.provider.lock() {
            *p = provider.map(|s| s.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            model = %model,
            provider = ?provider,
            "Session model/provider persisted to meta file + config_change_tx notified"
        );
    }

    /// Persist the per-session multi-account `account_id` pick to the
    /// meta file. Mirrors [`update_model_provider`] for the multi-account
    /// dimension: updates the in-memory field, writes the meta file, and
    /// notifies the config-change channel so MQTT re-publishes the
    /// session_config envelope (front-end `providerAccountId` selector).
    pub fn update_account_id(&self, account_id: &str) {
        if let Ok(mut a) = self.account_id.lock() {
            *a = Some(account_id.to_string());
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            account_id = %account_id,
            "Session account_id persisted to meta file + config_change_tx notified"
        );
    }

    /// Return the persisted reasoning_effort string, if any.
    pub fn reasoning_effort(&self) -> Option<String> {
        self.reasoning_effort.lock().ok().and_then(|r| r.clone())
    }

    /// Persist the per-session reasoning_effort override to meta file.
    ///
    /// Updates in-memory state and writes the meta file.
    pub fn update_reasoning_effort(&self, effort: Option<String>) {
        if let Ok(mut r) = self.reasoning_effort.lock() {
            *r = effort;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            "Session reasoning_effort persisted to meta file"
        );
    }

    /// Update `reasoning_effort` in-memory **without** calling
    /// `write_meta()` or `notify_config_change()`.
    ///
    /// Used by `SessionManager::route_model_switch` to pre-set the
    /// new model's default `reasoning_effort` **before** calling
    /// `apply_config()`.  This way, the single `notify_config_change()`
    /// inside `apply_config()` publishes a snapshot that already
    /// contains the correct `reasoning_effort` for the new model —
    /// there is no window where a stale value from the previous model
    /// is published.
    ///
    /// `write_meta()` and `config_version` increment are handled by
    /// the subsequent `apply_config()` call.
    pub fn set_reasoning_effort_raw(&self, effort: Option<String>) {
        if let Ok(mut r) = self.reasoning_effort.lock() {
            *r = effort;
        }
    }

    /// Return the persisted temperature, if any.
    pub fn temperature(&self) -> Option<f32> {
        self.temperature.lock().ok().and_then(|t| *t)
    }

    /// Persist the per-session temperature override to meta file.
    pub fn update_temperature(&self, temperature: Option<f32>) {
        if let Ok(mut t) = self.temperature.lock() {
            *t = temperature;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            "Session temperature persisted to meta file"
        );
    }

    /// Return the persisted per-session context window override (ADR-074),
    /// if any. `None` = no override — the session inherits the per-agent
    /// resolution chain (Layer 1+ in ADR-026).
    pub fn context_window(&self) -> Option<u64> {
        self.context_window.lock().ok().and_then(|c| *c)
    }

    /// Persist the per-session context window override to meta file
    /// (ADR-074). `None` (or an invalid value such as `0` / out-of-range)
    /// clears the override: the field is normalized to `None` and omitted
    /// from disk, so "cleared" and "never set" are the same state.
    pub fn update_context_window(&self, context_window: Option<u64>) {
        let normalized =
            context_window.filter(|n| crate::agent::session_config::is_valid_context_window(*n));
        if let Ok(mut c) = self.context_window.lock() {
            *c = normalized;
        }
        self.write_meta();
        self.notify_config_change();
        tracing::info!(
            session_id = %self.session_id,
            has_override = normalized.is_some(),
            "Session context_window persisted to meta file"
        );
    }

    /// Return the persisted todo list, if any (ADR-060 §6.1).
    pub fn todos(&self) -> Option<Vec<TodoItem>> {
        self.todos.lock().ok().and_then(|t| t.clone())
    }

    /// Last calibrated session chars/token ratio, if any.
    pub fn model_ratio(&self) -> Option<f64> {
        self.model_ratio.lock().ok().and_then(|r| *r)
    }

    /// Persist the calibrated session chars/token ratio to the meta file.
    ///
    /// Written after each reliable LLM usage calibration so a resumed
    /// session restores the token-estimation scene (instead of default 3.5).
    /// Content-equal updates skip the write.
    pub fn set_model_ratio(&self, ratio: f64) {
        {
            let mut slot = self.model_ratio.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == Some(ratio) {
                return;
            }
            *slot = Some(ratio);
        }
        self.write_meta();
    }

    /// Persist the todo snapshot to the meta file (ADR-060 §6.1).
    ///
    /// Data flow: `todo_write` tool → `SessionState::update_todos()` →
    /// this method (sync mirror). `ConversationSession` is the single
    /// persistence owner; `SessionState` never writes meta directly.
    ///
    /// Write policy: content-equal updates skip the write entirely; changed
    /// updates persist IMMEDIATELY (metadata-mutation semantics, same as
    /// title/model/provider — `META_WRITE_COOLDOWN_MS` guards only the
    /// high-frequency `append_message` path). Immediate write guarantees
    /// the first `todo_write` after session creation survives a kill within
    /// the cooldown window (ADR-060 §6.1: restart must restore todos).
    /// Persist the todo snapshot to the meta file (ADR-060 §6.1).
    ///
    /// Data flow: `todo_write` tool → `SessionState::update_todos()` →
    /// this method (sync mirror). `ConversationSession` is the single
    /// persistence owner; `SessionState` never writes meta directly.
    ///
    /// Write policy: content-equal updates skip the write entirely; changed
    /// updates persist IMMEDIATELY (metadata-mutation semantics, same as
    /// title/model/provider — `META_WRITE_COOLDOWN_MS` guards only the
    /// high-frequency `append_message` path). Immediate write guarantees
    /// the first `todo_write` after session creation survives a kill within
    /// the cooldown window (ADR-060 §6.1: restart must restore todos).
    pub fn set_todos(&self, todos: &[TodoItem]) {
        {
            let mut slot = self.todos.lock().unwrap_or_else(|e| e.into_inner());
            // Skip the write when the content is unchanged — a byte-stable
            // todo list must not touch the meta file (ADR-060 §5.4/§6.1).
            if slot.as_deref() == Some(todos) {
                return;
            }
            *slot = if todos.is_empty() {
                None
            } else {
                Some(todos.to_vec())
            };
        }
        // Changed content → persist immediately (metadata mutation).
        self.write_meta();
        tracing::debug!(
            session_id = %self.session_id,
            todo_count = todos.len(),
            "Todo snapshot persisted to meta file"
        );
    }

    /// The per-session tool narrowing, or `None` when the session inherits
    /// the agent-level configuration verbatim.
    pub fn tool_policy(&self) -> Option<SessionToolPolicy> {
        self.tool_policy.lock().ok().and_then(|p| p.clone())
    }

    /// Persist the per-session tool narrowing.
    ///
    /// `None` (and an empty policy) both mean "inherit the agent layer", so
    /// they are stored as `None` — that is what makes the UI's per-group
    /// "follow the agent" reset return the row to the state a never-toggled
    /// session is in, instead of leaving an empty override behind that would
    /// keep the session pinned against future agent changes.
    ///
    /// Write policy mirrors [`Self::set_todos`]: content-equal updates skip
    /// the write, changed updates persist immediately (this is a metadata
    /// mutation, not the high-frequency message path).
    pub fn set_tool_policy(&self, policy: Option<SessionToolPolicy>) {
        let normalised = policy.filter(|p| !p.is_empty());
        {
            let mut slot = self
                .tool_policy
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if *slot == normalised {
                return;
            }
            *slot = normalised.clone();
        }
        self.write_meta();
        tracing::info!(
            session_id = %self.session_id,
            inherits_agent = normalised.is_none(),
            disabled_builtin_tools = normalised
                .as_ref()
                .map(|p| p.disabled_builtin_tools.len())
                .unwrap_or(0),
            disabled_mcp_servers = normalised
                .as_ref()
                .map(|p| p.disabled_mcp_servers.len())
                .unwrap_or(0),
            "Session tool policy persisted to meta"
        );
    }

    /// ADR-076 §决策 4: record the owning account.
    ///
    /// Called **once** by the session-creation path. Ownership is an
    /// immutable fact (invariant 4), so a later call that would *change*
    /// it is ignored with a warning rather than silently re-assigning the
    /// session; an idempotent re-set of the same value is a no-op.
    pub fn set_initiator(&self, initiator: Option<String>) {
        {
            let mut slot = self.initiator.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == initiator {
                return;
            }
            if slot.is_some() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "session ownership is immutable — ignoring re-assignment"
                );
                return;
            }
            *slot = initiator;
        }
        // Persist immediately: `ConversationSession::new` writes the meta
        // file before the owner is known, and the listing/authorization
        // paths read that file. Leaving the owner in memory only would
        // expose the session as ownerless (writable by anyone) to every
        // reader until some unrelated mutation happened to flush meta.
        self.write_meta();
    }

    /// ADR-076 §决策 4: the owning account, if any (`None` = legacy /
    /// local mode).
    pub fn initiator(&self) -> Option<String> {
        self.initiator.lock().ok().and_then(|u| u.clone())
    }

    /// ADR-076 §决策 4 (rev.): record the human accounts granted read-only
    /// awareness of this session.
    ///
    /// Called **once** by the intent-creation path with the Gateway-
    /// resolved seed carried on the Intent wire. Like ownership this is a
    /// creation-time fact: a later call that would *change* a non-empty
    /// list is ignored with a warning, and an empty seed is a no-op so a
    /// human-origin session (which never seeds this) keeps its empty list
    /// without a meta flush. Idempotent re-set of the same list is a no-op.
    pub fn set_aware_users(&self, users: Vec<String>) {
        {
            let mut slot = self.aware_users.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == users {
                return;
            }
            if !slot.is_empty() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "aware_users is a creation-time snapshot — ignoring re-assignment"
                );
                return;
            }
            *slot = users;
        }
        // Persist immediately for the same reason `set_initiator` does: the
        // listing/authorization paths read the meta file, and a seed left
        // in memory only would hide the entitled readers until an unrelated
        // mutation happened to flush.
        self.write_meta();
    }

    /// The human accounts with read-only awareness of this session.
    pub fn aware_users(&self) -> Vec<String> {
        self.aware_users.lock().ok().map(|a| a.clone()).unwrap_or_default()
    }

    /// Plan D2: record the human accounts allowed to **steer** this session.
    ///
    /// Same creation-time contract as [`Self::set_aware_users`] — one shot from
    /// the intent-creation path, write-once, empty seed is a no-op — because
    /// the roster mirrors the ACL the Gateway resolved when it delivered. It
    /// exists so an agent-to-agent run whose launch parameters are unusable has
    /// a writer: without it the only party that could fix the model is the
    /// agent that dispatched the work, and it has already been told the run
    /// failed.
    pub fn set_interveners(&self, users: Vec<String>) {
        {
            let mut slot = self.interveners.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == users {
                return;
            }
            if !slot.is_empty() {
                tracing::warn!(
                    session_id = %self.session_id,
                    "interveners is a creation-time snapshot — ignoring re-assignment"
                );
                return;
            }
            *slot = users;
        }
        self.write_meta();
    }

    /// The human accounts that may steer this session (plan D2).
    pub fn interveners(&self) -> Vec<String> {
        self.interveners.lock().ok().map(|i| i.clone()).unwrap_or_default()
    }

    /// ADR-076 §决策 4: whether this session is restricted to its owner.
    ///
    /// An unset visibility means public — see [`SessionVisibility`].
    pub fn is_private(&self) -> bool {
        self.visibility()
            .is_some_and(SessionVisibility::is_private)
    }

    /// ADR-076 §决策 4: the raw visibility setting (`None` = unset =
    /// public).
    pub fn visibility(&self) -> Option<SessionVisibility> {
        self.visibility.lock().ok().and_then(|v| *v)
    }

    /// ADR-076 §决策 4: set the read visibility and persist it.
    ///
    /// Mutable by design (unlike [`Self::set_initiator`]): sharing a
    /// session is a reversible user decision, not an identity fact.
    /// `None` clears the field, restoring the public default — and,
    /// because the field is `skip_serializing_if`, restoring the
    /// pre-ADR-076 on-disk shape.
    pub fn set_visibility(&self, visibility: Option<SessionVisibility>) {
        {
            let mut slot = self.visibility.lock().unwrap_or_else(|e| e.into_inner());
            if *slot == visibility {
                return;
            }
            *slot = visibility;
        }
        self.write_meta();
    }

    /// Design 27 §8.2 / ADR-100 D9: the Chat session this execution session
    /// was started from (stamped by `set_chat_binding`), if any. A turn the
    /// user composes directly in this session owes that Chat a result even
    /// when no routed request carried the debt, so the turn-end echo reads
    /// this binding. `None` for a session that never came from a Chat.
    pub fn chat_session_id(&self) -> Option<String> {
        self.chat_session_id
            .lock()
            .ok()
            .and_then(|c| c.clone())
    }

    /// Design 27 §8.2: bind this execution session to a Chat session and
    /// mark it `Members`-visible in one persisted step. Called once at
    /// creation from the `chat:` routing path; the pair is what makes the
    /// group read check (`is_readable_by`) work without an ACL table.
    pub fn set_chat_binding(&self, chat_session_id: &str) {
        {
            let mut slot = self
                .chat_session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if slot.as_deref() == Some(chat_session_id)
                && self.visibility() == Some(SessionVisibility::Members)
            {
                return;
            }
            *slot = Some(chat_session_id.to_string());
        }
        {
            let mut v = self.visibility.lock().unwrap_or_else(|e| e.into_inner());
            *v = Some(SessionVisibility::Members);
        }
        self.write_meta();
    }

    /// THE single entry point for ALL config changes (ADR-047).
    ///
    /// Synchronous: memory + meta.json + MQTT notification.
    /// Called from SessionManager / SessionConfigService, NOT from SessionTask.
    ///
    /// After mutation, `config_version` is incremented so `SessionTask`
    /// can detect the change at the next turn boundary and apply
    /// deferred LLM-side effects via `llm_effects::apply_llm_effects`.
    pub fn apply_config(&self, delta: &crate::agent::session_config::SessionConfigDelta) {
        let mut changed = false;

        if let Some(ref model) = delta.model {
            if let Ok(mut m) = self.model.lock() {
                *m = Some(model.clone());
            }
            changed = true;
        }
        if let Some(ref provider) = delta.provider {
            if let Ok(mut p) = self.provider.lock() {
                *p = Some(provider.clone());
            }
            changed = true;
        }
        if let Some(ref account_id) = delta.account_id {
            if let Ok(mut a) = self.account_id.lock() {
                *a = Some(account_id.clone());
            }
            changed = true;
        }
        if let Some(ref workspace_id) = delta.workspace_id {
            if let Ok(mut w) = self.workspace_id.lock() {
                *w = Some(workspace_id.clone());
            }
            changed = true;
        }
        if let Some(ref effort) = delta.reasoning_effort {
            if let Ok(mut r) = self.reasoning_effort.lock() {
                *r = Some(effort.clone());
            }
            changed = true;
        }
        if let Some(temp) = delta.temperature {
            if let Ok(mut t) = self.temperature.lock() {
                *t = Some(temp);
            }
            changed = true;
        }
        // ADR-074: context_window override. Write-path normalization:
        // the HTTP layer already rejects out-of-range values with 400,
        // so this branch only guards against hand-edited meta / stale
        // callers — `Some(0)` or any out-of-range value means "clear"
        // (fall back to the per-agent chain) and is normalized to `None`
        // so the field disappears from disk (D4 / §1.3).
        if let Some(cw) = delta.context_window {
            let normalized = if crate::agent::session_config::is_valid_context_window(cw) {
                Some(cw)
            } else {
                tracing::warn!(
                    session_id = %self.session_id,
                    context_window = cw,
                    "Session context_window invalid, clearing override"
                );
                None
            };
            if let Ok(mut c) = self.context_window.lock() {
                *c = normalized;
            }
            changed = true;
        }
        if let Some(ref title) = delta.title {
            // A `title` on the config path is always a **human** rename
            // (this is the `PUT /sessions/{sid}/config` write), so it stamps
            // `TitleSource::User` and the automatic title call can never
            // take the field back. Memory-only here: the tail of this
            // function persists once for every field in the delta.
            changed |= self.store_title(title, TitleSource::User);
        }

        if changed {
            self.write_meta();
            self.notify_config_change();
            self.config_version.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Monotonic config version counter (ADR-047).
    ///
    /// `SessionTask` polls this at turn boundaries. A change since the
    /// last poll indicates config was mutated during the previous
    /// inference turn; the task should apply deferred LLM-side effects.
    pub fn config_version(&self) -> u64 {
        self.config_version.load(Ordering::Acquire)
    }

    /// Read-only snapshot of current session config (ADR-047).
    ///
    /// Used by HTTP GET, MQTT retained, and LLM-side effect application.
    pub fn config_snapshot(&self) -> crate::agent::session_config::SessionConfigSnapshot {
        crate::agent::session_config::SessionConfigSnapshot {
            model: self.model.lock().ok().and_then(|m| m.clone()),
            provider: self.provider.lock().ok().and_then(|p| p.clone()),
            account_id: self.account_id.lock().ok().and_then(|a| a.clone()),
            workspace_id: self.workspace_id.lock().ok().and_then(|w| w.clone()),
            reasoning_effort: self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            temperature: self.temperature.lock().ok().and_then(|t| *t),
            context_window: self.context_window.lock().ok().and_then(|c| *c),
            title: self.current_title.lock().ok().and_then(|t| t.clone()),
        }
    }

    /// Return the full [`SessionTokens`] (last + totals), if any LLM call
    /// has been recorded yet.
    ///
    /// Used on resume to seed the frontend "context usage" indicator with
    /// the same raw `prompt_tokens`/`completion_tokens` that the most
    /// recent LLM response reported. Window-derived fields
    /// (`context_window`, `usable_context`, `usage_percent`) are
    /// recomputed at resume time from the *current* model capabilities —
    /// this getter only returns the raw API-fact values.
    pub fn tokens(&self) -> Option<SessionTokens> {
        self.tokens.lock().ok().and_then(|t| t.clone())
    }

    /// Return the per-session lifetime LLM-call count, if any LLM call has
    /// been recorded yet. Mirrors [`Self::tokens`]: `None` before the
    /// first call, then monotonically increasing for the session's life.
    pub fn llm_call_counter(&self) -> Option<u32> {
        self.llm_call_counter.lock().ok().and_then(|c| *c)
    }

    /// Bump the per-session LLM-call counter and return the new 1-based
    /// value. The single mutation owner, mirroring `accumulate_llm_usage`
    /// for tokens: persists to meta.json and notifies the state relay so
    /// the retained `session_state` snapshot carries the fresh count.
    ///
    /// Called once per real LLM response in
    /// `AgentLoop::process_llm_response_usage` — compaction /
    /// title-generation calls use different paths and must NOT bump.
    pub fn bump_llm_call_counter(&self) -> u32 {
        let next = self.apply_llm_call_counter();
        self.write_meta();
        self.notify_state_change();
        next
    }

    /// In-memory half of [`Self::bump_llm_call_counter`].
    fn apply_llm_call_counter(&self) -> u32 {
        self.llm_call_counter
            .lock()
            .ok()
            .map(|mut guard| {
                let next = guard.unwrap_or(0).saturating_add(1);
                *guard = Some(next);
                next
            })
            .unwrap_or(0)
    }

    /// The session's current LLM speed / responsiveness averages.
    pub fn perf(&self) -> Option<SessionPerf> {
        self.perf.lock().ok().and_then(|p| p.clone())
    }

    /// Record one completed LLM round-trip — token usage, wall-clock speed /
    /// TTFT, and the per-session call count — in a **single** persisted
    /// write.
    ///
    /// This is the only entry point the dialog path should use. The three
    /// accumulators describe the same event, so writing them through their
    /// individual persisting wrappers would issue three full-row
    /// `INSERT ... ON CONFLICT` upserts and three state-change notifications
    /// per LLM call, on the hottest path in the runtime. The invariant here
    /// is deliberate and test-pinned: **one round-trip, one meta write**.
    ///
    /// Returns the post-increment 1-based call count, matching
    /// [`Self::bump_llm_call_counter`], so the caller can stamp it onto the
    /// live `ContextUsage` push without a second read.
    ///
    /// `tps` / `ttft_ms` are this call's measurements; `None` (no output
    /// produced, no usage reported, the stream cancelled before its first
    /// token) folds as "no measurement", never as 0.
    ///
    /// `attribution` folds the same usage into the per-model detail map
    /// (`SessionMeta.model_usage`) — see [`Self::apply_model_usage`].
    pub fn record_llm_round(
        &self,
        usage: &UsageInfo,
        tps: Option<f64>,
        ttft_ms: Option<f64>,
        attribution: &ModelUsageAttribution<'_>,
    ) -> u32 {
        self.apply_llm_usage(usage);
        self.apply_model_usage(usage, attribution);
        self.apply_llm_perf(tps, ttft_ms);
        let iteration = self.apply_llm_call_counter();
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown.
        self.notify_state_change();
        iteration
    }

    /// In-memory half of the perf accumulation: fold one call's measurements
    /// into the session accumulators without touching storage.
    ///
    /// Each figure advances against its own sample count (see
    /// [`SessionPerf::merged`]), so a call that measured only TTFT still
    /// yields an honest speed mean.
    fn apply_llm_perf(&self, tps: Option<f64>, ttft_ms: Option<f64>) {
        if tps.is_none() && ttft_ms.is_none() {
            return;
        }
        let next = {
            let Ok(mut guard) = self.perf.lock() else {
                return;
            };
            let merged = guard
                .clone()
                .unwrap_or_default()
                .merged(tps, ttft_ms);
            *guard = Some(merged.clone());
            merged
        };
        tracing::debug!(
            session_id = %self.session_id,
            avg_tps = ?next.avg_tps(),
            avg_ttft_ms = ?next.avg_ttft_ms(),
            tps_samples = next.tps_samples,
            ttft_samples = next.ttft_ms_samples,
            "Recorded LLM performance sample"
        );
    }

    /// Persist a single LLM call's raw `usage` into the session token
    /// accumulator (ADR-027).
    ///
    /// Semantics:
    /// - `last_input` / `last_output` are **always** overwritten with the
    ///   raw Provider values, including zero. This makes the snapshot
    ///   honestly reflect what the Provider returned (e.g. when
    ///   `prompt_tokens_reliable == false` and the local tokenizer
    ///   fallback would have produced a different number).
    /// - `total_input` only accumulates when `usage.prompt_tokens > 0`;
    ///   a Provider fallback does not silently pollute the running sum.
    /// - `total_output` always accumulates (Providers report completion
    ///   counts more reliably than prompt counts, and a zero here is
    ///   usually a true zero — e.g. an aborted streaming response).
    ///
    /// `last_active_at` is bumped and the meta file is rewritten on every
    /// call. Callers should invoke this once per LLM round-trip, not on
    /// every streaming event.
    pub fn accumulate_llm_usage(
        &self,
        usage: &UsageInfo,
        attribution: &ModelUsageAttribution<'_>,
    ) {
        self.apply_llm_usage(usage);
        self.apply_model_usage(usage, attribution);
        self.write_meta();
        // Hot field — the relay task coalesces these behind a 3 s cooldown.
        self.notify_state_change();
    }

    /// In-memory half of [`Self::accumulate_llm_usage`]: fold one call's
    /// usage into the token accumulator without touching storage.
    ///
    /// Split out so [`Self::record_llm_round`] can fold a whole LLM
    /// round-trip (tokens + speed + call count) and pay for exactly one
    /// meta write. See that method for the persistence invariant.
    fn apply_llm_usage(&self, usage: &UsageInfo) {
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-027 / ADR-066: the fold rules (zero-skip on input +
            // cache_read, `last_*` overwritten with raw Provider values)
            // live in `SessionTokens::folded_with_call` — the single owner
            // shared with the per-model detail fold and the Chat ledger.
            let prev = guard.clone().unwrap_or_default();
            *guard = Some(prev.folded_with_call(usage));
        }
    }

    /// In-memory fold of one call's usage into the per-model detail map
    /// (`SessionMeta.model_usage`) without touching storage.
    ///
    /// Mirrors the ADR-027 / ADR-066 zero-skip gate from
    /// [`Self::apply_llm_usage`] exactly (input + cache_read share the
    /// `prompt_tokens > 0` gate; output + cache_write always accumulate),
    /// so Σ detail entries == the `tokens` cumulative totals at every
    /// persist point — the store's upsert diff then maintains the
    /// agent-level `token_stats` aggregate against that invariant.
    ///
    /// Cost folding is poison-on-unknown: a fresh bucket takes the call's
    /// `cost_delta` (which may be `None`), an existing bucket only keeps a
    /// running cost while both sides are known; the first `None` contribution
    /// flips the bucket's cost to `None` permanently (until
    /// `rebuild_token_stats` / a corrected attribution — "宁可 miss 也不估计").
    fn apply_model_usage(&self, usage: &UsageInfo, attribution: &ModelUsageAttribution<'_>) {
        let key = model_usage_key(attribution.provider_id, attribution.model_id);
        if let Ok(mut guard) = self.model_usage.lock() {
            let map = guard.get_or_insert_with(Default::default);
            acowork_core::session_meta::fold_model_usage_entry(
                map,
                &key,
                usage,
                attribution.cost_delta,
            );
        }
    }

    /// Persist a compaction LLM call's raw `usage` into the session token
    /// accumulator.
    ///
    /// Unlike [`Self::accumulate_llm_usage`], this method does **not** overwrite
    /// `last_input` with the compaction LLM's `prompt_tokens`. The compaction
    /// LLM was given the **full pre-compaction history** plus a summary
    /// instruction as input, so its prompt size is unrepresentative of the
    /// post-compaction session state — overwriting `last_input` would inflate
    /// the displayed context usage until the next main-dialog LLM call
    /// recalibrates it via `accumulate_llm_usage`.
    ///
    /// What this method does:
    /// - Accumulates `total_input` / `total_output` for billing/metrics parity
    ///   with main-dialog calls (the tokens really were spent, just on a
    ///   meta-call).
    /// - Preserves the previous `last_input` / `last_output` so the next
    ///   `emit_session_state()` push continues to reflect the most recent
    ///   user-facing LLM call.
    /// - Writes meta and notifies the state relay so the cumulative totals
    ///   appear in the next `SessionStateChanged` push.
    ///
    /// **Caller contract**: invoke exactly once per successful compaction,
    /// after the summary LLM call returns and before
    /// [`Self::set_history_anchor`] (which anchors `last_input` to the
    /// post-compaction `history.token_count()`).
    pub fn accumulate_compaction_usage(
        &self,
        usage: &UsageInfo,
        attribution: &ModelUsageAttribution<'_>,
    ) {
        self.apply_model_usage(usage, attribution);
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-066: the `last_*` snapshot (and the cache breakdown that
            // belongs to it) is preserved — the fold primitive is the
            // single owner of that rule plus the totals gates.
            let prev = guard.clone().unwrap_or_default();
            *guard = Some(prev.folded_totals_preserving_last(usage));
        }
        self.write_meta();
        self.notify_state_change();
    }

    /// Anchor `last_input` to the post-compaction history size so the next
    /// `emit_session_state()` push reports the new (smaller) `usage_percent`
    /// **immediately**, without waiting for the next main-dialog LLM call.
    ///
    /// `new_tokens` typically comes from `history.token_count()` after
    /// `replace_middle_with_summary`. It is a **heuristic** local estimate,
    /// not a Provider-reported value — the next `accumulate_llm_usage()`
    /// call will overwrite it with the API's authoritative `prompt_tokens`
    /// for the next main dialog turn.
    ///
    /// Why this is needed:
    /// - `emit_session_state()` derives `context_usage.usage_percent` from
    ///   `tokens.last_input`. Before this anchor, that field still reflects
    ///   the pre-compaction LLM call's `prompt_tokens`, which is much
    ///   larger than the post-compaction history.
    /// - Without this anchor, the `SessionStateChanged` push sent via
    ///   `notify_state_change()` (triggered by `accumulate_compaction_usage`)
    ///   carries a stale, inflated percentage that contradicts the
    ///   standalone `ContextUsage` event also published at the same instant.
    ///   Frontends that key off `SessionStateChanged` then show a confusing
    ///   "70% before, 20% after next message" jump.
    ///
    /// `last_output` is set to 0 because there is no completion event
    /// associated with the compaction event itself; the summary's completion
    /// tokens were already counted into `total_output` by
    /// `accumulate_compaction_usage`.
    pub fn set_history_anchor(&self, new_tokens: u64) {
        if let Ok(mut guard) = self.tokens.lock() {
            // ADR-066: cache `total_*` fields are Provider-aggregated
            // metrics that must survive the anchor rewrite — the
            // post-compaction history size has no bearing on how many
            // tokens the previous LLM calls hit from cache.
            //
            // `last_cache_*` are zeroed in lock-step with `last_output`
            // = 0: there is no fresh per-turn cache breakdown until the
            // next `accumulate_llm_usage` call, mirroring the rationale
            // for `last_input` being overwritten by the anchor value.
            let (total_input, total_output, total_cache_read, total_cache_write) = guard
                .as_ref()
                .map(|t| {
                    (
                        t.total_input,
                        t.total_output,
                        t.total_cache_read,
                        t.total_cache_write,
                    )
                })
                .unwrap_or((0, 0, 0, 0));
            *guard = Some(SessionTokens {
                last_input: new_tokens,
                last_output: 0,
                total_input,
                total_output,
                last_cache_read: 0,
                last_cache_write: 0,
                total_cache_read,
                total_cache_write,
            });
        }
        self.write_meta();
        self.notify_state_change();
    }
}

// Send + Sync are auto-derived: all fields (String, Mutex<X: Send>,
// AtomicBool/AtomicU64, Instant, UnboundedSender, PathBuf) are Send + Sync.

/// Manual `Clone` so the struct can be cheaply captured into a spawned task
/// (e.g. session-end distillation that needs to call
/// [`Self::accumulate_llm_usage`] after the parent has already `.close()`d).
///
/// Each clone gets fresh `Mutex` / `Atomic` guards holding the same inner
/// value at the moment of cloning; later mutations on one clone are not
/// observed by another clone (the clone is a logical snapshot for read-only
/// purposes — callers must not mutate shared state from two clones
/// concurrently). The writer-thread channel sender is shared so any clone
/// can still append JSONL entries until the writer thread receives
/// `Shutdown`.
impl Clone for ConversationSession {
    fn clone(&self) -> Self {
        Self {
            session_id: self.session_id.clone(),
            agent_id: self.agent_id.clone(),
            created_at: self.created_at.clone(),
            current_title: std::sync::Mutex::new(
                self.current_title.lock().ok().and_then(|t| t.clone()),
            ),
            title_source: std::sync::Mutex::new(
                self.title_source.lock().ok().and_then(|s| *s),
            ),
            workspace_id: std::sync::Mutex::new(
                self.workspace_id.lock().ok().and_then(|w| w.clone()),
            ),
            model: std::sync::Mutex::new(self.model.lock().ok().and_then(|m| m.clone())),
            provider: std::sync::Mutex::new(self.provider.lock().ok().and_then(|p| p.clone())),
            account_id: std::sync::Mutex::new(self.account_id.lock().ok().and_then(|a| a.clone())),
            reasoning_effort: std::sync::Mutex::new(
                self.reasoning_effort.lock().ok().and_then(|r| r.clone()),
            ),
            temperature: std::sync::Mutex::new(self.temperature.lock().ok().and_then(|t| *t)),
            context_window: std::sync::Mutex::new(self.context_window.lock().ok().and_then(|c| *c)),
            todos: std::sync::Mutex::new(self.todos.lock().ok().and_then(|t| t.clone())),
            tool_policy: std::sync::Mutex::new(
                self.tool_policy.lock().ok().and_then(|p| p.clone()),
            ),
            initiator: std::sync::Mutex::new(self.initiator.lock().ok().and_then(|u| u.clone())),
            visibility: std::sync::Mutex::new(self.visibility.lock().ok().and_then(|v| *v)),
            chat_session_id: std::sync::Mutex::new(self.chat_session_id.lock().ok().and_then(|c| c.clone())),
            aware_users: std::sync::Mutex::new(
                self.aware_users.lock().ok().map(|a| a.clone()).unwrap_or_default(),
            ),
            interveners: std::sync::Mutex::new(
                self.interveners.lock().ok().map(|i| i.clone()).unwrap_or_default(),
            ),
            tokens: std::sync::Mutex::new(self.tokens.lock().ok().and_then(|t| t.clone())),
            model_usage: std::sync::Mutex::new(
                self.model_usage.lock().ok().and_then(|m| m.clone()),
            ),
            llm_call_counter: std::sync::Mutex::new(
                self.llm_call_counter.lock().ok().and_then(|c| *c),
            ),
            perf: std::sync::Mutex::new(self.perf.lock().ok().and_then(|p| p.clone())),
            model_ratio: std::sync::Mutex::new(self.model_ratio.lock().ok().and_then(|r| *r)),
            message_count: AtomicU64::new(self.message_count.load(Ordering::Relaxed)),
            last_meta_write: std::sync::Mutex::new(
                self.last_meta_write
                    .lock()
                    .ok()
                    .map(|i| *i)
                    .unwrap_or_else(Instant::now),
            ),
            sender: self.sender.clone(),
            session_file_path: self.session_file_path.clone(),
            conversations_dir: self.conversations_dir.clone(),
            // ADR-106: the round side table is addressed by path, and the writer's
            // active-round tracking is *shared* (Arc) rather than snapshotted — a
            // clone must never be able to fork the round identity, since a second
            // tracker would silently drop the coordinates the single writer records.
            rounds_path: self.rounds_path.clone(),
            round_stamp: std::sync::Mutex::new(
                self.round_stamp.lock().ok().and_then(|s| s.clone()),
            ),
            active_round: Arc::clone(&self.active_round),
            // Shared, not snapshotted — see the field's note.
            records: Arc::clone(&self.records),
            config_change_tx: self.config_change_tx.clone(),
            state_change_tx: self.state_change_tx.clone(),
            config_version: AtomicU64::new(self.config_version.load(Ordering::Relaxed)),
            last_status: std::sync::Mutex::new(
                self.last_status
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default(),
            ),
            last_ratio: std::sync::Mutex::new(
                self.last_ratio
                    .lock()
                    .ok()
                    .map(|r| *r)
                    .unwrap_or(crate::token::counter::DEFAULT_RATIO),
            ),
            last_context_usage: std::sync::Mutex::new(
                self.last_context_usage
                    .lock()
                    .ok()
                    .map(|s| s.clone())
                    .unwrap_or_default(),
            ),
            pending_intents: std::sync::Mutex::new(
                self.pending_intents.lock().ok().map(|p| p.clone()).unwrap_or_default(),
            ),
            // Share the job-registry handle so clones can still project
            // background_shell_jobs into SessionState (UI refresh hooks stay
            // registered against the owning session id).
            shell_jobs: std::sync::Mutex::new(
                self.shell_jobs.lock().ok().and_then(|g| g.clone()),
            ),
            // Same reason as `shell_jobs`: clones project the running
            // background_subagent_jobs into their SessionState snapshots.
            subagent_jobs: std::sync::Mutex::new(
                self.subagent_jobs.lock().ok().and_then(|g| g.clone()),
            ),
            // ADR-067: the sections cache is owned per-session — each clone
            // starts empty and receives its own writes. Sharing it (Arc)
            // would require an Arc<Mutex<…>> for no benefit, since
            // `cache_context_usage_sections` always overwrites with the
            // latest value and the writer is single-threaded per session.
            last_context_usage_sections: std::sync::Mutex::new(None),
            // ADR-024: share the same Arc with the original — clones observe
            // future compaction writes from the writer thread exactly like
            // the parent does. This matches the comment above that the
            // sender is shared for the same reason.
            last_compaction_offset: self.last_compaction_offset.clone(),
            // A clone is a read-only snapshot: it never persists (see the
            // field's note and `Drop`).
            meta_owner: false,
        }
    }
}

impl Drop for ConversationSession {
    fn drop(&mut self) {
        // Only the owning instance persists. A clone is a snapshot taken at
        // clone time (the relays keep one alive to hold their channels
        // open), and it is dropped *after* the owner — persisting from it
        // would overwrite the row with that stale snapshot.
        if !self.meta_owner {
            return;
        }
        // Force-flush the final state to the meta file so the frontend sees
        // the correct message_count and last_active_at even if the last
        // `append_message` fell within the cooldown window.
        self.write_meta();
        // ADR-043: notify both relays so the final snapshots are published
        // before the channels are dropped. Best-effort - the receivers may
        // already be gone, in which case `send` is a silent no-op.
        // Empty session_id acts as a Drop sentinel - the relay falls back
        // to its own ConversationSession clone for the real snapshot.
        let _ = self.config_change_tx.send(ConfigChange {
            snapshot: acowork_core::mqtt_proto::SessionConfig::default(),
        });
        let _ = self.state_change_tx.send(StateChange {
            snapshot: acowork_core::mqtt_proto::SessionState::default(),
        });
    }
}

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
    if let Some(store) = session_sqlite_registry().lock().unwrap().get(&db_path) {
        return Ok(store.clone());
    }
    let db = Arc::new(
        acowork_sqlite::SqliteStore::open_dim_agnostic(&db_path).map_err(|e| {
            std::io::Error::other(format!("open sqlite store {}: {e}", db_path.display()))
        })?,
    );
    session_sqlite_registry()
        .lock()
        .unwrap()
        .insert(db_path, db.clone());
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
fn session_meta_db_path(conversations_dir: &Path) -> PathBuf {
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
    if let Some(store) = session_meta_registry().lock().unwrap().get(&db_path) {
        return Ok(store.clone());
    }
    let db = acowork_sqlite::SqliteStore::open_dim_agnostic(&db_path).map_err(|e| {
        std::io::Error::other(format!("open session-meta store {}: {e}", db_path.display()))
    })?;
    let store: Arc<dyn SessionMetaStore> =
        Arc::new(acowork_sqlite::SqliteSessionMetaStore::new(Arc::new(db)));

    session_meta_registry()
        .lock()
        .unwrap()
        .insert(db_path, store.clone());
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
        let rounds_path = crate::rounds::rounds_path(conversations_dir, session_id);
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
/// address is [`crate::agent::session::chat_candidates`]' rule, and the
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
fn window_for(total: u64, offset: u64, limit: u32, from_tail: bool) -> (u64, u64, u64) {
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
fn snap_to_record_boundaries(continues: &[bool], start: u64, end: u64) -> (u64, u64) {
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

/// [`continues_record`] for one log LINE, read off its raw bytes.
///
/// The index scan classifies a row as it assigns its coordinate, and it must not
/// materialise a whole `ConversationEntry` (content, metadata, display…) to do
/// it: the probe keeps exactly the three fields the taxonomy reads and goes
/// through the same [`transcript_row`] the entry-level path uses. Two copies of
/// the rule would let the record boundary and the collapse disagree about where
/// a run begins.
fn continues_record_log_row(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct RowProbe {
        #[serde(default)]
        role: String,
        #[serde(default)]
        metadata: Option<serde_json::Value>,
    }
    let Ok(probe) = serde_json::from_slice::<RowProbe>(body) else {
        // A line that does not parse is not a record anyone can project; the
        // page reader skips it too. Treating it as "a record of its own" keeps
        // the boundary walk honest — it can only ever stop at a broken line.
        return false;
    };
    transcript_row(&probe.role, hidden_flag(probe.metadata.as_ref())) != TranscriptRow::Barrier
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
    opens_turn_row(&entry.role, entry.metadata.as_ref())
}

/// The turn-boundary rule, over the two facts it actually uses.
///
/// Split out because the index scan cannot afford to materialise a whole entry
/// per row, and the rule must not exist twice (see [`hidden_flag`] for the same
/// argument about the record map).
fn opens_turn_row(role: &str, metadata: Option<&serde_json::Value>) -> bool {
    if role != "user" {
        return false;
    }
    // A row the transcript never shows cannot open an exchange the reader can
    // navigate to.
    if hidden_flag(metadata) {
        return false;
    }
    // A `user` row the Runtime wrote to wake or steer the model (`"system"`)
    // is not a person typing. The key and the value live in the data model —
    // a second copy here is how the turn map and the restorer start disagreeing
    // about whether a row is human.
    acowork_core::message_origin::persisted_user_row_name(role, metadata)
        != Some(acowork_core::message_origin::INJECTED_NOTICE_NAME)
}

/// [`starts_turn`] over a raw log line, for the index scan.
///
/// A line that does not parse is never a boundary: the page readers skip it
/// too, and treating a corrupt line as "a turn of its own" would invent turns
/// nobody can navigate to.
fn starts_turn_log_row(body: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct RowProbe {
        #[serde(default)]
        role: String,
        #[serde(default)]
        metadata: Option<serde_json::Value>,
    }
    match serde_json::from_slice::<RowProbe>(body) {
        Ok(probe) => opens_turn_row(&probe.role, probe.metadata.as_ref()),
        Err(_) => false,
    }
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
                crate::agent::doc_deliverables::backfill_removal(meta, &e.content);
            }
            metadatas.push(metadata);
        }
        let facts =
            crate::agent::artifact_facts::fold_run(metadatas.iter().map(|m| m.as_ref()));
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
                .and_then(crate::agent::intent_turn::IntentDisplay::from_metadata)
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn turns_open_on_human_rows_and_cover_every_row() {
        // A turn is one human message plus the agent's response. The bitmap is
        // one bool per row (`starts_turn`), and the spans must tile the log with
        // no gaps: a reader that cannot place a row inside a turn cannot restore
        // to it.
        let flags = [true, false, false, true, false];
        let spans = turn_spans_from_flags(&flags);
        assert_eq!(
            spans,
            vec![
                TurnSpan { index: 0, start: 0, end: 3 },
                TurnSpan { index: 1, start: 3, end: 5 },
            ]
        );
        assert_eq!(spans[0].message_count(), 3);
    }

    #[test]
    fn leading_rows_before_the_first_human_row_belong_to_turn_zero() {
        // A log may open with an assistant row or a system banner. Dropping those
        // rows would leave the oldest screen unreachable, so they join turn 0.
        let spans = turn_spans_from_flags(&[false, false, true, false]);
        assert_eq!(spans[0], TurnSpan { index: 0, start: 0, end: 2 });
        assert_eq!(spans[1], TurnSpan { index: 1, start: 2, end: 4 });
    }

    #[test]
    fn a_log_without_a_human_row_is_one_turn() {
        let spans = turn_spans_from_flags(&[false, false, false]);
        assert_eq!(spans, vec![TurnSpan { index: 0, start: 0, end: 3 }]);
        assert!(turn_spans_from_flags(&[]).is_empty());
    }

    #[test]
    fn consecutive_human_rows_are_separate_turns() {
        // Two messages typed back to back (a stop, then a correction) — each one
        // is its own exchange, so each gets its own turn and its own rail mark.
        let spans = turn_spans_from_flags(&[true, true, true]);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[1], TurnSpan { index: 1, start: 1, end: 2 });
    }

    #[test]
    fn an_injected_user_row_does_not_open_a_turn() {
        // The Runtime wakes the model by appending a `user` row (a shell-job
        // completion notice, a budget warning) tagged `metadata.name = "system"`.
        // Treating it as a boundary invented a phantom turn between two real
        // exchanges: one extra rail mark, and every position below it off by one —
        // "I clicked a user message and the marker landed on the wrong exchange".
        let entry = |role: &str, metadata: Option<serde_json::Value>| ConversationEntry {
            id: "m1".to_string(),
            ts: "2026-01-01T00:00:00.000Z".to_string(),
            role: role.to_string(),
            content: "x".to_string(),
            metadata,
            kind: None,
        };
        assert!(starts_turn(&entry("user", None)));
        assert!(!starts_turn(&entry(
            "user",
            Some(serde_json::json!({"name": "system", "type": "shell_job_completed"}))
        )));
        // A hidden row is not something a reader can navigate to either.
        assert!(!starts_turn(&entry(
            "user",
            Some(serde_json::json!({"internal": true}))
        )));
        assert!(!starts_turn(&entry("assistant", None)));
    }

    #[test]
    fn the_index_scan_applies_the_same_boundary_rule() {
        // The scan cannot afford a full entry per row (see `opens_turn_row`), so
        // its light probe must reach the SAME verdict — a divergence here is a
        // turn map that disagrees with the rows it was built from.
        let human = br#"{"id":"a","role":"user","content":"hi"}"#;
        let notice =
            br#"{"id":"b","role":"user","content":"[shell job finished]","metadata":{"name":"system"}}"#;
        let assistant = br#"{"id":"c","role":"assistant","content":"ok"}"#;
        assert!(starts_turn_log_row(human));
        assert!(!starts_turn_log_row(notice));
        assert!(!starts_turn_log_row(assistant));
        assert!(!starts_turn_log_row(b"{not json"));
    }

    #[test]
    fn the_writer_drops_the_archived_prefix_and_keeps_writing() {
        // What archiving means at the only layer that can make it true: the rows
        // before the cut leave the log (they live in `branches/B-*.jsonl` now), the
        // log index and the round side table stop describing rows that no longer
        // exist, and the next append still lands.
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        session.append_message("user", "archived goal", None);
        session.append_message("assistant", "archived conclusion", None);
        let path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let cut = loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.lines().count() >= 2 || std::time::Instant::now() > deadline {
                break text.len() as u64;
            }
        };
        session.truncate_front(cut);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.is_empty(), "the archived prefix must be gone, got {after:?}");
        assert!(
            !work_dir
                .join("conversations")
                .join(format!("{}.jsonl.rounds", session_id))
                .exists(),
            "round coordinates addressed the dropped rows: the side table must go"
        );

        session.append_message("user", "after the archive", None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            if text.contains("after the archive") || std::time::Instant::now() > deadline {
                assert!(text.contains("after the archive"), "append lost the row: {text:?}");
                assert!(!text.contains("archived goal"), "the prefix came back: {text:?}");
                break;
            }
        }
    }

    #[test]
    fn the_writer_appends_the_turn_map_with_the_coordinate() {
        // Same invariant class as `writer_fast_path_keeps_the_record_map_in_sync`:
        // the coordinate, the record map and the turn map are three views of one
        // row. A fast path that advances one without the others makes every turn
        // after it describe the wrong rows.
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        session.append_message("user", "first", None);
        session.append_message("assistant", "reply", None);
        session.append_message("user", "second", None);
        session.append_message("assistant", "reply 2", None);

        let path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        // The writer is a thread: wait until every row is on disk AND indexed,
        // exactly as the record-map test does — otherwise the assertion races the
        // flush and reads a half-scanned log.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let spans = loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let spans = turn_spans(&path).unwrap();
            if spans.last().is_some_and(|s| s.end == 4) || std::time::Instant::now() > deadline {
                break spans;
            }
        };
        assert_eq!(spans.len(), 2, "two human rows → two turns");
        assert_eq!(spans[0].start, 0);
        assert_eq!(spans[1].start, 2);
        assert_eq!(spans[1].end, 4, "the turn runs to the end of the log");
    }

    #[test]
    fn meta_header_detector_never_matches_a_real_entry() {
        // The v1 metadata header carries both marker tokens and neither of the
        // fields a real `ConversationEntry` always serializes.
        assert!(looks_like_meta_header(br#"{"version":1,"session_id":"sess-1"}"#));
        // A genuine first message whose *body* happens to embed both marker
        // tokens must NOT be classified as a header: `strip_legacy_header_line`
        // physically rewrites the file, so a false positive would delete a real
        // row (the data-loss guard for ADR-096 open calibration).
        let real = r#"{"id":"x","ts":"2026-01-01T00:00:00.000Z","role":"assistant","content":"{\"version\":1,\"session_id\":\"sess-1\"}","metadata":null}"#;
        assert!(!looks_like_meta_header(real.as_bytes()));
    }

    #[test]
    fn test_generate_session_id() {
        let id = generate_session_id();
        // Format: YYYYMMDD_HHMMSS_xxxxxx (6-char short UUID)
        let parts: Vec<&str> = id.split('_').collect();
        assert_eq!(
            parts.len(),
            3,
            "Session ID should have 3 parts separated by underscores"
        );
        assert_eq!(parts[0].len(), 8, "Date part should be 8 chars (YYYYMMDD)");
        assert_eq!(parts[1].len(), 6, "Time part should be 6 chars (HHMMSS)");
        assert_eq!(parts[2].len(), 6, "Short UUID should be 6 chars");
        assert!(
            parts[0].chars().all(|c| c.is_ascii_digit()),
            "Date should be digits"
        );
        assert!(
            parts[1].chars().all(|c| c.is_ascii_digit()),
            "Time should be digits"
        );
    }

    #[test]
    fn writer_fast_path_keeps_the_record_map_in_sync() {
        // Regression: the writer's append fast path advanced the coordinate
        // count without appending the row's classification, so the record map
        // fell behind the coordinates and the next `groups=stub` page read went
        // out of bounds — the request 500'd and the chat surface rendered with
        // no rows at all (reported: "switching sessions shows nothing").
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        session.append_message("user", "go", None);
        session.append_message("thought", "looking around", None);
        session.append_message(
            "tool_call",
            "{}",
            Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"})),
        );
        session.append_message(
            "tool_result",
            "ok",
            Some(serde_json::json!({"tool_call_id": "c1"})),
        );
        session.append_message("assistant", "done", None);

        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        // The writer is a thread; wait until every row is on disk AND indexed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let Ok(page) = read_messages_paginated_indexed(
                &file_path,
                0,
                50,
                false,
                PageUnit::Records,
            ) else {
                continue;
            };
            if page.total == 5 {
                assert_eq!(page.offset, 0);
                assert_eq!(page.limit, 5);
                let reaches_tail = page.reaches_log_tail();
                let records = collapse_explore_runs(page.messages, reaches_tail);
                assert_eq!(records.len(), 3, "user + one stub + assistant");
                let meta = records[1].metadata.as_ref().expect("stub metadata");
                assert_eq!(meta["start"], 1);
                assert_eq!(meta["end"], 4);
                assert_eq!(meta["steps"], 2, "thought + tool_call, result folds in");
                let rt = tokio::runtime::Runtime::new().unwrap();
                rt.block_on(async { session.close().await.unwrap() });
                return;
            }
        }
        panic!("writer never published 5 rows of index");
    }

    /// A user message that lands MID-RUN must not leave the run with two block
    /// identities.
    ///
    /// Two derivations exist for "which record does this row belong to": the
    /// writer's rolling tracker (`record_complete`) and the page's window
    /// annotation. They are only equal if the page's window starts on a record
    /// boundary — the insertion row is a barrier, so it is one, but the rows
    /// written AFTER it must still all name the same record on both paths.
    /// When they disagree the client holds one run twice (a chip beside its own
    /// rows) — the reported "explore block split in two after a mid-run
    /// message".
    #[test]
    fn mid_run_user_insertion_leaves_one_block_identity_for_the_run() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _cfg, _state) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        let mut written: Vec<(String, AppendedRow)> = Vec::new();
        let mut push = |role: &str, content: &str, meta: Option<serde_json::Value>| {
            let id = uuid::Uuid::new_v4().to_string();
            let row = session.append_message_with_id(role, content, meta, Some(id.clone()));
            written.push((id, row));
        };
        let call = |n: &str| {
            Some(serde_json::json!({"tool_name": "bash", "tool_call_id": n}))
        };

        push("user", "first ask", None);
        push("thought", "looking", None);
        push("tool_call", "{}", call("c1"));
        push("tool_result", "ok", Some(serde_json::json!({"tool_call_id": "c1"})));
        // The human types again while the turn is still running.
        push("user", "stop, do it this way", None);
        push("thought", "understood", None);
        push("tool_call", "{}", call("c2"));
        push("tool_result", "ok", Some(serde_json::json!({"tool_call_id": "c2"})));
        push("thought", "wrapping up", None);

        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut last_err = String::new();
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let Ok(page) =
                read_messages_paginated_indexed(&file_path, 0, 50, false, PageUnit::Records)
            else {
                last_err = "page read failed".into();
                continue;
            };
            let rows = std::mem::take(&mut { page.messages });
            if rows.len() < written.len() {
                last_err = format!("{}/{} rows indexed", rows.len(), written.len());
                continue;
            }
            // Path 1: what the live stream told the client when each row landed.
            let mut live: std::collections::HashMap<String, String> = Default::default();
            for (id, row) in written.iter() {
                live.insert(id.clone(), row.identity.block_id.clone());
            }
            // Path 2: what the page annotates the same rows with.
            let ids = annotate_record_identities(rows.iter().map(|(_, e)| e), true);
            for ((_, entry), page_id) in rows.iter().zip(ids.iter()) {
                if transcript_row_of(entry) != TranscriptRow::Member {
                    continue;
                }
                assert_eq!(
                    live.get(&entry.id).cloned().unwrap_or_default(),
                    page_id.block_id,
                    "row {} ({}) names a different record on the live path than on the page",
                    entry.id,
                    entry.role
                );
            }
            // And the post-insertion run is ONE record: the rows after the
            // second user row all carry the same block id.
            let after_insert = written[5..]
                .iter()
                .map(|(_, i)| i.identity.block_id.clone());
            let distinct: std::collections::BTreeSet<String> = after_insert.collect();
            assert_eq!(
                distinct.len(),
                1,
                "the run after the insertion reported {} block ids: {distinct:?}",
                distinct.len()
            );
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async { session.close().await.unwrap() });
            return;
        }
        panic!("writer never published the rows: {last_err}");
    }

    #[test]
    fn test_conversation_writer_basic() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let agent_id = "com.test.agent";

        // Create session and write messages
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: agent_id.to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)), // unlimited in tests
        )
        .unwrap();
        session.append_message("user", "Hello", None);
        session.append_message(
            "assistant",
            "Hi there!",
            Some(serde_json::json!({"model": "test-model"})),
        );
        session.append_message("tool_call", r#"{"path": "test.txt"}"#, None);

        // Give writer thread time to process
        std::thread::sleep(std::time::Duration::from_millis(50));

        // Close session
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });

        // Verify file contents
        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let content = std::fs::read_to_string(&file_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3, "ADR-024: 3 data lines, no metadata header");

        // First line is user message
        let entry: ConversationEntry = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(entry.role, "user");
        assert_eq!(entry.content, "Hello");
        assert!(entry.metadata.is_none());

        // Second line is assistant message
        let entry: ConversationEntry = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(entry.role, "assistant");
        assert_eq!(entry.content, "Hi there!");
        assert_eq!(
            entry.metadata,
            Some(serde_json::json!({"model": "test-model"}))
        );

        // Third line is tool_call
        let entry: ConversationEntry = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(entry.role, "tool_call");
        assert_eq!(entry.content, r#"{"path": "test.txt"}"#);

        // Verify the meta row exists in the session-meta store (SQLite).
        let meta = read_session_meta(&work_dir.join("conversations"), &session_id)
            .expect("Per-session meta row must exist");
        assert_eq!(meta.version, CONVERSATION_FORMAT_VERSION);
        assert_eq!(meta.session_id, session_id);
        assert_eq!(meta.agent_id, agent_id);
    }

    /// ADR-076 §决策 4: `initiator` is an additive, optional field — meta
    /// files written before the account system load as `None` (legacy /
    /// local mode), and a session with an owner round-trips.
    #[test]
    fn session_meta_initiator_is_backward_compatible() {
        let legacy = r#"{"version":1,"session_id":"s-1","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(legacy).unwrap();
        assert_eq!(meta.initiator, None);

        let mut owned = meta.clone();
        owned.initiator = Some("u-alice".into());
        let json = serde_json::to_string(&owned).unwrap();
        assert!(json.contains("u-alice"));
        let back: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(back.initiator.as_deref(), Some("u-alice"));

        // An unowned session must not carry the key at all (the disk
        // format stays byte-identical to pre-ADR-076 for local mode).
        assert!(!serde_json::to_string(&meta).unwrap().contains("initiator"));

        // A sidecar file written by the `user_id` era still loads: the
        // rename is a vocabulary change, not a data migration.
        let old_name = r#"{"version":1,"session_id":"s-2","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false,"user_id":"u-bob"}"#;
        let meta: SessionMeta = serde_json::from_str(old_name).unwrap();
        assert_eq!(meta.initiator.as_deref(), Some("u-bob"));
    }

    /// ADR-076 §决策 4: `visibility` is absent-on-disk by default and
    /// **absent means public** — upgrading must not retroactively hide
    /// every pre-existing session from its user.
    #[test]
    fn session_meta_visibility_is_absent_by_default_and_means_public() {
        let legacy = r#"{"version":1,"session_id":"s-1","agent_id":"a","created_at":"t",
            "message_count":0,"last_active_at":"t","corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(legacy).unwrap();
        assert_eq!(meta.visibility, None);
        assert!(!meta.visibility.is_some_and(SessionVisibility::is_private));

        // Explicitly private round-trips, and explicitly public is
        // serializable too.
        for (v, wire) in [
            (SessionVisibility::Private, "\"private\""),
            (SessionVisibility::Public, "\"public\""),
        ] {
            let mut m = meta.clone();
            m.visibility = Some(v);
            let json = serde_json::to_string(&m).unwrap();
            assert!(json.contains(wire), "{json} should contain {wire}");
            assert_eq!(
                serde_json::from_str::<SessionMeta>(&json).unwrap().visibility,
                Some(v)
            );
        }

        // Unset visibility leaves no key behind — the disk format stays
        // byte-identical to pre-ADR-076.
        assert!(!serde_json::to_string(&meta).unwrap().contains("visibility"));
    }

    /// Dropping a **clone** must not touch the meta row.
    ///
    /// The relays hold a clone taken at session creation (no title, no
    /// message count) purely to keep their channels open, and they are
    /// dropped *after* the owning instance. Persisting from that snapshot
    /// wiped the row back to its creation state — the "a titled session
    /// shows up as Untitled in the history list" defect.
    #[test]
    fn clone_drop_does_not_persist_stale_meta() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-clone-drop-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "clone-drop",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        // Exactly what `create_frontend_session` hands the two relays.
        let snapshot = session.clone();

        assert!(session.set_generated_title("把workflow的默认图标换成这个"));
        let conversations = dir.join("conversations");
        let before = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(
            before.title.as_deref(),
            Some("把workflow的默认图标换成这个")
        );

        drop(snapshot);

        let after = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(
            after.title.as_deref(),
            Some("把workflow的默认图标换成这个"),
            "dropping a snapshot must not wipe the persisted title"
        );
        assert_eq!(after.message_count, before.message_count);

        // The owner still persists on its own drop.
        session.set_user_title("renamed");
        drop(session);
        let owned = read_session_meta(&conversations, "clone-drop").unwrap();
        assert_eq!(owned.title.as_deref(), Some("renamed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `set_visibility` persists, is idempotent, and clearing it restores
    /// the public default (ADR-076 §决策 4).
    #[test]
    fn set_visibility_persists_and_clears_back_to_public() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-visibility-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "visibility",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        assert!(!session.is_private(), "default must be public");

        session.set_visibility(Some(SessionVisibility::Private));
        assert!(session.is_private());
        assert!(session.build_meta().visibility.is_some_and(|v| v.is_private()));

        // Persisted, not just in memory.
        let on_disk = read_session_meta(&dir.join("conversations"), "visibility").unwrap();
        assert_eq!(on_disk.visibility, Some(SessionVisibility::Private));

        // Clearing restores the public default.
        session.set_visibility(None);
        assert!(!session.is_private());
        let on_disk = read_session_meta(&dir.join("conversations"), "visibility").unwrap();
        assert_eq!(on_disk.visibility, None);
    }

    /// `set_initiator` is the single writer and is immutable after the
    /// first call (ADR-076 §决策 4).
    #[test]
    fn set_initiator_is_write_once() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-meta-owner-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (session, _cfg, _state) = ConversationSession::new(
            &dir,
            "owned",
            SessionConfig {
                agent_id: "a".into(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            10,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        session.set_initiator(Some("u-alice".into()));
        assert_eq!(session.initiator().as_deref(), Some("u-alice"));
        session.set_initiator(Some("u-bob".into()));
        assert_eq!(session.initiator().as_deref(), Some("u-alice"));
        assert_eq!(session.build_meta().initiator.as_deref(), Some("u-alice"));
    }

    /// Seed a session-meta row plus an empty JSONL so the prune path has
    /// something to archive.  Avoids spinning up a `ConversationSession` (and
    /// its background writer thread) for what is a pure store-layout test.
    fn seed_session(conv: &Path, sid: &str, owner: Option<&str>, last_active_at: &str) {
        std::fs::create_dir_all(conv).unwrap();
        let meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: sid.to_string(),
            agent_id: "com.test.agent".to_string(),
            created_at: "2026-09-01T00:00:00Z".to_string(),
            initiator: owner.map(str::to_string),
            visibility: None,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: last_active_at.to_string(),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
            model_usage: None,
            title_source: None,
        };
        std::fs::write(conv.join(format!("{}.jsonl", sid)), "").unwrap();
        // ADR-106 D4: a session's round side table sits next to its transcript,
        // so the prune path has one to carry along.
        crate::rounds::append_record(
            &crate::rounds::rounds_path(conv, sid),
            &crate::rounds::RoundRecord {
                round_id: format!("r:{sid}"),
                user: Some(1),
                answer: Some(1),
                card: None,
                terminal: true,
                status: Some("completed".to_string()),
                ts: last_active_at.to_string(),
            },
        )
        .unwrap();
        write_session_meta(conv, &meta).unwrap();
    }

    #[test]
    fn prune_excess_sessions_is_per_owner_not_per_agent() {
        // ADR-076 §决策 4: the cap is per **owner**. Before the account
        // system an agent had exactly one user, so a global cap was the
        // same thing; with a shared agent a global cap lets one account's
        // activity archive another account's history.
        //
        // Alice's sessions are deliberately the OLDEST files on disk: the
        // pre-ADR-076 global cap would prune hers first, which is exactly
        // the bug this test pins down.
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");

        for i in 0..2 {
            seed_session(
                &conv,
                &format!("alice_{i}"),
                Some("u-alice"),
                &format!("2026-09-01T00:00:0{i}Z"),
            );
        }
        for i in 0..3 {
            seed_session(
                &conv,
                &format!("bob_{i}"),
                Some("u-bob"),
                &format!("2026-09-02T00:00:0{i}Z"),
            );
        }
        for i in 0..3 {
            seed_session(
                &conv,
                &format!("legacy_{i}"),
                None,
                &format!("2026-09-03T00:00:0{i}Z"),
            );
        }

        // 8 sessions total, cap 2 → only the two over-cap buckets shed one
        // session each. A global cap would have pruned 6.
        assert_eq!(prune_excess_sessions(&conv, 2), 2);

        // Alice is at the cap → untouched, even though she owns the oldest
        // files. This is the assertion the old implementation failed.
        for i in 0..2 {
            assert!(conv.join(format!("alice_{i}.jsonl")).exists());
            assert!(session_meta_exists(&conv, &format!("alice_{i}")));
        }

        // Bob is over the cap → exactly his oldest session is archived.
        assert!(conv.join("bob_0.jsonl.archive").exists());
        assert!(!conv.join("bob_0.jsonl").exists());
        assert!(!session_meta_exists(&conv, "bob_0"));
        // ADR-106 D4: the side table is archived with the transcript it indexes,
        // so no orphaned round index is left naming a session the list no longer
        // has — and the surviving session keeps its own.
        assert!(conv.join("bob_0.jsonl.rounds.archive").exists());
        assert!(!crate::rounds::rounds_path(&conv, "bob_0").exists());
        assert!(crate::rounds::rounds_path(&conv, "bob_1").exists());
        for i in 1..3 {
            assert!(conv.join(format!("bob_{i}.jsonl")).exists());
            assert!(session_meta_exists(&conv, &format!("bob_{i}")));
        }

        // Ownerless sessions (pre-ADR-076 / local mode) form one bucket and
        // keep the pre-existing semantics.
        assert!(conv.join("legacy_0.jsonl.archive").exists());
        assert!(!session_meta_exists(&conv, "legacy_0"));
        assert!(conv.join("legacy_2.jsonl").exists());

        // Nothing is over a cap of 100.
        assert_eq!(prune_excess_sessions(&conv, 100), 0);
    }

    /// `delete_session_meta` must drop the store row, so the next listing no
    /// longer advertises a session whose history is gone.
    #[test]
    fn delete_session_meta_drops_the_session_from_the_listing() {
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");
        seed_session(&conv, "s-keep", None, "2026-01-01T00:00:00Z");
        seed_session(&conv, "s-drop", None, "2026-01-02T00:00:00Z");
        assert_eq!(scan_sessions_from_meta(&conv).len(), 2);

        delete_session_meta(&conv, "s-drop").unwrap();

        let ids: Vec<String> = scan_sessions_from_meta(&conv)
            .into_iter()
            .map(|(sid, _)| sid)
            .collect();
        assert_eq!(ids, vec!["s-keep".to_string()]);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "must not live inside")]
    fn doubled_conversations_dir_trips_the_session_meta_guard() {
        // ADR-076 regression: `POST /sessions/{sid}/open` passed an already
        // joined `…/conversations` dir to a helper that joined it again, so
        // the store opened (and filled) `…/conversations/memory/private.sqlite`
        // — a second, empty DB next to the JSONL logs.
        let temp_dir = TempDir::new().unwrap();
        let conv = temp_dir.path().join("conversations");
        assert_eq!(
            session_meta_db_path(&conv),
            temp_dir.path().join("memory").join("private.sqlite")
        );
        session_meta_db_path(&conv.join("conversations"));
    }

    #[test]
    fn write_meta_skips_when_jsonl_deleted() {
        // Regression: `ConversationSession::write_meta` used to rewrite the
        // session meta unconditionally. A detached distill task holding an
        // `Arc<ConversationSession>` could therefore re-create a meta row for
        // a session whose JSONL had already been deleted by
        // `SessionManager::delete_session`. On the next startup the orphan row
        // was scanned as the "latest" session and resume failed because the
        // JSONL was gone. Fix: `write_meta` returns early when the JSONL file
        // no longer exists.
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();

        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();

        let conversations_dir = work_dir.join("conversations");
        let jsonl_path = conversations_dir.join(format!("{}.jsonl", session_id));

        // Pre-condition: the JSONL exists and the meta row is present.
        assert!(jsonl_path.exists());
        assert!(session_meta_exists(&conversations_dir, &session_id));

        // Shut down the writer so the JSONL handle is released (required
        // to delete the file on Windows), then simulate the delete path:
        // `SessionManager::delete_session` removes BOTH the JSONL and the
        // meta row. The guard must then prevent `write_meta` from
        // re-creating the orphan row.
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });
        std::fs::remove_file(&jsonl_path).unwrap();
        delete_session_meta(&conversations_dir, &session_id).unwrap();
        assert!(!jsonl_path.exists());
        assert!(!session_meta_exists(&conversations_dir, &session_id));

        // The guard must prevent the meta row from being re-created.
        session.write_meta();
        assert!(
            !session_meta_exists(&conversations_dir, &session_id),
            "write_meta must not re-create a meta row once its JSONL is gone"
        );
    }

    #[test]
    fn test_find_latest_session() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        // ADR-082 §4 step 3: find_latest_session reads the SQLite meta store.
        let base = chrono::Utc::now();
        let ids = vec![
            (
                "20260503_100000_aaaaaa",
                (base - chrono::Duration::hours(3))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ),
            (
                "20260503_120000_bbbbbb",
                base.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), // newest
            ),
            (
                "20260503_110000_cccccc",
                (base - chrono::Duration::hours(1))
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            ),
        ];
        for (id, ts) in &ids {
            let meta = SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: CONVERSATION_FORMAT_VERSION,
                session_id: id.to_string(),
                agent_id: "com.test".to_string(),
                created_at: ts.clone(),
                initiator: None,
                visibility: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: ts.clone(),
                tokens: None,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                corrupted: false,
            chat_session_id: None,
                model_usage: None,
                title_source: None,
            };
            write_session_meta(&conv_dir, &meta).unwrap();
        }

        let latest = find_latest_session(&conv_dir);
        assert_eq!(latest, Some("20260503_120000_bbbbbb".to_string()));
    }

    #[test]
    fn test_read_messages_paginated() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        let session_id = "20260503_100000_test01";
        let file_path = conv_dir.join(format!("{}.jsonl", session_id));

        // ADR-024: write 5 messages directly (no metadata header).
        {
            let mut file = std::fs::File::create(&file_path).unwrap();

            for i in 0..5 {
                let entry = ConversationEntry {
                    id: format!("msg-{}", i),
                    ts: chrono::Utc::now().to_rfc3339(),
                    role: if i % 2 == 0 { "user" } else { "assistant" }.to_string(),
                    content: format!("Message {}", i),
                    metadata: None,
                    kind: None,
                };
                serde_json::to_writer(&mut file, &entry).unwrap();
                writeln!(file).unwrap();
            }
        }

        // Page 1: offset=0, limit=10 → first 5 (full conversation).
        let page = read_messages_paginated(&file_path, 0, 10, false).unwrap();
        assert_eq!(page.offset, 0);
        assert_eq!(page.limit, 5);
        assert_eq!(page.total, 5);
        assert_eq!(page.messages.len(), 5);
        assert_eq!(page.messages[0].content, "Message 0");
        assert_eq!(page.messages[4].content, "Message 4");

        // Page 2: offset=0, limit=2 → oldest 2 messages (Message 0, 1).
        let page = read_messages_paginated(&file_path, 0, 2, false).unwrap();
        assert_eq!(page.offset, 0);
        assert_eq!(page.limit, 2);
        assert_eq!(page.total, 5);
        assert_eq!(page.messages.len(), 2);
        assert_eq!(page.messages[0].content, "Message 0");
        assert_eq!(page.messages[1].content, "Message 1");

        // Page 3: offset=2, limit=2 → entries [2, 4) (Message 2, 3).
        let page2 = read_messages_paginated(&file_path, 2, 2, false).unwrap();
        assert_eq!(page2.offset, 2);
        assert_eq!(page2.limit, 2);
        assert_eq!(page2.total, 5);
        assert_eq!(page2.messages.len(), 2);
        assert_eq!(page2.messages[0].content, "Message 2");
        assert_eq!(page2.messages[1].content, "Message 3");

        // Page 4: offset=4, limit=2 → entries [4, 6) clamped to total → Message 4 only.
        let page3 = read_messages_paginated(&file_path, 4, 2, false).unwrap();
        assert_eq!(page3.offset, 4);
        assert_eq!(page3.limit, 1);
        assert_eq!(page3.total, 5);
        assert_eq!(page3.messages.len(), 1);
        assert_eq!(page3.messages[0].content, "Message 4");

        // Page 5: offset past the end → empty page, offset/total still meaningful.
        let out_of_range = read_messages_paginated(&file_path, 10, 2, false).unwrap();
        assert_eq!(out_of_range.offset, 10);
        assert_eq!(out_of_range.limit, 0);
        assert_eq!(out_of_range.total, 5);
        assert!(out_of_range.messages.is_empty());

        // Page 6: offset=0, limit=3 → first 3 messages (Message 0, 1, 2).
        let first3 = read_messages_paginated(&file_path, 0, 3, false).unwrap();
        assert_eq!(first3.offset, 0);
        assert_eq!(first3.limit, 3);
        assert_eq!(first3.total, 5);
        assert_eq!(first3.messages[0].content, "Message 0");
        assert_eq!(first3.messages[1].content, "Message 1");
        assert_eq!(first3.messages[2].content, "Message 2");

        // from_tail=true, limit=3 → latest 3 messages (Message 2, 3, 4).
        // Mirrors the pre-ADR-050 "latest 3" page for regression coverage.
        let tail3 = read_messages_paginated(&file_path, 0, 3, true).unwrap();
        assert_eq!(tail3.offset, 2);
        assert_eq!(tail3.limit, 3);
        assert_eq!(tail3.total, 5);
        assert_eq!(tail3.messages[0].content, "Message 2");
        assert_eq!(tail3.messages[1].content, "Message 3");
        assert_eq!(tail3.messages[2].content, "Message 4");

        // from_tail=true with limit > total → full conversation.
        let tail_all = read_messages_paginated(&file_path, 0, 10, true).unwrap();
        assert_eq!(tail_all.offset, 0);
        assert_eq!(tail_all.limit, 5);
        assert_eq!(tail_all.messages[0].content, "Message 0");
        assert_eq!(tail_all.messages[4].content, "Message 4");

        // Symmetric scroll-newer step: from offset=2 (got Message 2,3), ask
        // for offset=4 to load Message 4.
        let next = read_messages_paginated(&file_path, 4, 2, false).unwrap();
        assert_eq!(next.messages[0].content, "Message 4");

        // Empty file → empty page with zeroed totals.
        std::fs::write(&file_path, "").unwrap();
        let empty = read_messages_paginated(&file_path, 0, 10, false).unwrap();
        assert_eq!(empty.offset, 0);
        assert_eq!(empty.limit, 0);
        assert_eq!(empty.total, 0);
        assert!(empty.messages.is_empty());
    }

    /// §6: the seek/`data_index` windowing must be a faithful re-implementation
    /// of the old forward-parse reader. On a 10k-line log every data window
    /// equals the matching slice of one full sequential read, and a `from_tail`
    /// window equals the last `limit` entries with the correct echoed offset.
    #[test]
    fn read_messages_paginated_forward_tail_equivalence_large() {
        let dir = TempDir::new().unwrap();
        const N: u64 = 10_000;
        let entries: Vec<ConversationEntry> = (0..N)
            .map(|i| make_entry(&format!("msg-{i}"), "user", &format!("Message {i}")))
            .collect();
        let path = write_test_jsonl(&dir, "big", &entries);

        // Ground truth: one full forward read (bounded by total, not the log).
        let all = read_messages_paginated(&path, 0, N as u32, false).unwrap();
        assert_eq!(all.total, N);
        assert_eq!(all.messages.len() as u64, N);
        let contents: Vec<String> = all.messages.iter().map(|m| m.content.clone()).collect();

        // Forward windows at assorted (offset, limit) equal the ground slice.
        for (off, lim) in [
            (0u64, 1u32),
            (0, 100),
            (9_999, 1),
            (4_990, 20),
            (9_000, 2_000), // clamps to the last 1_000
            (12_000, 50),   // past the end -> empty
        ] {
            let page = read_messages_paginated(&path, off, lim, false).unwrap();
            let start = off.min(N) as usize;
            let end = (off + lim as u64).min(N) as usize;
            let got: Vec<String> = page.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(got, contents[start..end], "forward off={off} lim={lim}");
            assert_eq!(page.total, N);
        }

        // `from_tail` windows equal the last `lim` entries; the echoed offset
        // is the forward offset the caller "should have asked for".
        for lim in [1u32, 20, 500, 10_000, 20_000] {
            let page = read_messages_paginated(&path, 0, lim, true).unwrap();
            let want_start = N.saturating_sub(lim as u64) as usize;
            let got: Vec<String> = page.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(got, contents[want_start..], "from_tail lim={lim}");
            assert_eq!(page.offset as usize, want_start);
            assert_eq!(page.total, N);
        }
    }

    /// §7: the incremental tail reader resolves line-number coordinates against
    /// the byte-offset index rather than re-scanning from the head. The cold
    /// path (writer counter absent) reconciles once via the log index; the warm
    /// path uses the caller's cached count. Both return the identical trailing
    /// window, and a coordinate past the end clamps to empty.
    #[test]
    fn read_messages_since_uses_byte_cursor_cold_and_warm() {
        let dir = TempDir::new().unwrap();
        const N: usize = 50;
        let entries: Vec<ConversationEntry> = (0..N)
            .map(|i| make_entry(&format!("m{i}"), "user", &format!("Message {i}")))
            .collect();
        let path = write_test_jsonl(&dir, "tail", &entries);
        let empty_map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        for line_number in [0usize, 1, 20, 49, 50, 100] {
            // Warm (cached count present) and cold (cached = 0) must agree.
            let warm = read_messages_since(&path, line_number, 0, &empty_map, "tail", N).unwrap();
            let cold = read_messages_since(&path, line_number, 0, &empty_map, "tail", 0).unwrap();
            assert_eq!(warm.total_lines, N, "warm physical count");
            assert_eq!(cold.total_lines, N, "cold physical count via log index");

            let want: Vec<String> = (line_number.min(N)..N)
                .map(|i| format!("Message {i}"))
                .collect();
            let warm_got: Vec<String> = warm.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(warm_got, want, "warm window from line {line_number}");
            let cold_got: Vec<String> = cold.messages.iter().map(|m| m.content.clone()).collect();
            assert_eq!(cold_got, want, "cold window from line {line_number}");
            assert!(warm.streaming.is_none(), "no active streaming line");
        }
    }

    #[test]
    fn test_session_resume() {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = "20260503_100000_resume";
        let agent_id = "com.test.resume";

        // Create initial session
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            session_id,
            SessionConfig {
                agent_id: agent_id.to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)), // unlimited in tests
        )
        .unwrap();
        session.append_message("user", "First message", None);
        std::thread::sleep(std::time::Duration::from_millis(50));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            session.close().await.unwrap();
        });

        // Resume session
        let (resumed, _config_rx2, _state_rx2) =
            ConversationSession::resume(work_dir, session_id, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(resumed.session_id(), session_id);
        assert_eq!(resumed.agent_id(), agent_id);

        resumed.append_message("assistant", "Resumed response", None);
        std::thread::sleep(std::time::Duration::from_millis(50));

        rt.block_on(async {
            resumed.close().await.unwrap();
        });

        // Verify file has both messages (ADR-024: no metadata header)
        let file_path = work_dir
            .join("conversations")
            .join(format!("{}.jsonl", session_id));
        let content = std::fs::read_to_string(&file_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "ADR-024: 2 data lines, no metadata header");

        let entry1: ConversationEntry = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(entry1.content, "First message");

        let entry2: ConversationEntry = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(entry2.content, "Resumed response");
    }

    #[test]
    fn test_scan_sessions_includes_corrupted() {
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();

        // ADR-082 §4 step 3: sessions live in the SQLite meta store.
        // Create a valid session with a meta row.
        let valid_id = "20260503_100000_valid";
        let valid_meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: valid_id.to_string(),
            agent_id: "com.test".to_string(),
            created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            initiator: None,
            visibility: None,
            title: Some("Valid".to_string()),
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            tokens: None,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
            model_usage: None,
            title_source: None,
        };
        write_session_meta(&conv_dir, &valid_meta).unwrap();

        // Create a corrupted session (corrupted flag set).
        let corrupt_id = "20260503_110000_corrupt";
        let corrupt_meta = SessionMeta {
            aware_users: Vec::new(),
            session_id: corrupt_id.to_string(),
            corrupted: true,
            title: None,
            ..valid_meta.clone()
        };
        write_session_meta(&conv_dir, &corrupt_meta).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (sessions, _total, _agent_totals) =
            rt.block_on(async { scan_sessions_async(conv_dir, None, None, SessionScope::Unfiltered).await.unwrap() });

        assert_eq!(
            sessions.len(),
            2,
            "Should find both valid and corrupted sessions"
        );

        let valid_session = sessions.iter().find(|s| s.session_id == valid_id).unwrap();
        assert!(!valid_session.corrupted);

        let corrupt_session = sessions
            .iter()
            .find(|s| s.session_id == corrupt_id)
            .unwrap();
        assert!(corrupt_session.corrupted);
        // ADR-024: corrupted sessions report whatever the meta file says;
        // title may be None (no recovery inference from JSONL header).
        assert_eq!(corrupt_session.title, None);
    }

    #[test]
    fn test_session_meta_serde_backward_compatible() {
        // ADR-024: SessionMeta uses `last_active_at` (new field) instead of
        // `updated_at`.  Old fields like `message_count` use `u64` with
        // `#[serde(default)]`.  Verify missing fields deserialize correctly.
        let old_json = r#"{"version":2,"session_id":"test","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert!(!meta.corrupted);
        assert_eq!(meta.session_id, "test");
    }

    // ── ADR-027: SessionTokens accumulation tests ─────────────────

    #[test]
    fn test_accumulate_llm_usage_basic() {
        // Two reliable calls accumulate correctly.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_basic", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 3_500,
                completion_tokens: 450,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 3_500,
                "last_input is the most recent raw value"
            );
            assert_eq!(tokens.last_output, 450);
            assert_eq!(tokens.total_input, 4_500);
            assert_eq!(tokens.total_output, 650);
        });
    }

    #[test]
    fn test_bump_llm_call_counter_monotonic_and_persists() {
        // Per-session lifetime LLM-call counter ("Iterations" display):
        // 1-based, monotonic, persisted to meta.json, and a resumed
        // session starts from the persisted value — so the count survives
        // Continue-after-max_iterations and process restarts.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_iter", cfg, 0, committed.clone()).unwrap();

            // None before the first LLM call.
            assert_eq!(session.llm_call_counter(), None);
            // 1-based and monotonic — never reset by Continue.
            assert_eq!(session.bump_llm_call_counter(), 1);
            assert_eq!(session.bump_llm_call_counter(), 2);
            assert_eq!(session.llm_call_counter(), Some(2));

            // Persisted to meta.json on disk.
            let meta = read_session_meta(&dir.join("conversations"), "tok_acc_iter").unwrap();
            assert_eq!(meta.llm_call_counter, Some(2));

            // Resumed session loads the persisted counter and keeps growing.
            session.close().await.unwrap();
            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "tok_acc_iter", committed).unwrap();
            assert_eq!(resumed.llm_call_counter(), Some(2));
            assert_eq!(resumed.bump_llm_call_counter(), 3);
        });
    }

    #[test]
    fn test_record_llm_round_folds_usage_perf_and_counter_once() {
        // One LLM round = one meta write carrying all three accumulators.
        // A call that measured only TTFT must not dilute the speed mean —
        // each field keeps its own sample count.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "perf_round", cfg, 0, committed.clone()).unwrap();

            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 1_000,
                        completion_tokens: 200,
                        total_tokens: 1_200,
                        ..Default::default()
                    },
                    Some(100.0),
                    Some(300.0),
                    &ModelUsageAttribution::default(),
                ),
                1
            );
            // A TTFT-only round: speed mean stays on its own single sample.
            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 2_500,
                        completion_tokens: 0,
                        total_tokens: 2_500,
                        ..Default::default()
                    },
                    None,
                    Some(140.0),
                    &ModelUsageAttribution::default(),
                ),
                2
            );

            let tokens = session.tokens().expect("tokens recorded");
            assert_eq!(tokens.total_input, 3_500);
            assert_eq!(tokens.total_output, 200);
            let perf = session.perf().expect("perf recorded");
            assert_eq!(perf.avg_tps(), Some(100.0), "TTFT-only round dilutes speed");
            assert_eq!(perf.avg_ttft_ms(), Some(220.0));
            assert_eq!(session.llm_call_counter(), Some(2));

            // A round with no perf observation still counts the call.
            assert_eq!(
                session.record_llm_round(
                    &UsageInfo {
                        prompt_tokens: 0,
                        completion_tokens: 50,
                        total_tokens: 50,
                        ..Default::default()
                    },
                    None,
                    None,
                    &ModelUsageAttribution::default(),
                ),
                3
            );

            session.close().await.unwrap();
            let meta = read_session_meta(&dir.join("conversations"), "perf_round").expect("meta");
            assert_eq!(meta.llm_call_counter, Some(3));
            let disk = meta.perf.expect("perf persisted");
            assert_eq!(disk.tps_samples, 1);
            assert_eq!(disk.ttft_ms_samples, 2);

            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "perf_round", committed).unwrap();
            let rperf = resumed.perf().expect("perf survives resume");
            assert_eq!(rperf.avg_tps(), Some(100.0));
            assert_eq!(rperf.avg_ttft_ms(), Some(220.0));
            assert_eq!(resumed.llm_call_counter(), Some(3));
        });
    }

    #[test]
    fn test_accumulate_llm_usage_skips_input_when_zero() {
        // Provider fallback (prompt_tokens == 0) must NOT pollute total_input
        // but MUST still record last_input as raw zero (ADR-027 honesty).
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_zero", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 100,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 0, // Provider fallback
                completion_tokens: 50,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 2_000,
                completion_tokens: 80,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 2_000,
                "last_input reflects the most recent raw Provider value"
            );
            assert_eq!(
                tokens.total_input, 3_000,
                "total_input skipped the prompt_tokens=0 call (1000 + 2000)"
            );
            assert_eq!(
                tokens.total_output, 230,
                "total_output accumulates every call (100 + 50 + 80)"
            );
        });
    }

    #[test]
    fn test_accumulate_llm_usage_saturating_overflow() {
        // saturating_add guards against pathological Provider counters.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_overflow", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: u64::MAX,
                completion_tokens: u64::MAX,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 1,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.last_input, 1,
                "last_input is the most recent raw value, not the sum"
            );
            assert_eq!(
                tokens.total_input,
                u64::MAX,
                "saturating_add caps total_input at u64::MAX"
            );
            assert_eq!(tokens.total_output, u64::MAX);
        });
    }

    #[test]
    fn test_session_tokens_serde_roundtrip() {
        let t = SessionTokens {
            last_input: 100,
            last_output: 20,
            total_input: 500,
            total_output: 80,
            // ADR-066: cache fields round-trip alongside the legacy 4.
            last_cache_read: 40,
            last_cache_write: 10,
            total_cache_read: 200,
            total_cache_write: 50,
        };
        let json = serde_json::to_string(&t).unwrap();
        let parsed: SessionTokens = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, t);
    }

    /// ADR-066: a v3 meta file written by an older Runtime has no cache
    /// fields.  Deserializing it must succeed with all cache counters at
    /// 0 (matches the "宁可 miss 也不估计" policy — the absence of cache
    /// data is treated as "0 reported", not as a sentinel).
    #[test]
    fn test_session_tokens_serde_backward_compat_without_cache_fields() {
        let legacy_json = r#"{
            "last_input": 100,
            "last_output": 20,
            "total_input": 500,
            "total_output": 80
        }"#;
        let parsed: SessionTokens = serde_json::from_str(legacy_json)
            .expect("old v3 meta without cache fields must still parse");
        assert_eq!(parsed.last_input, 100);
        assert_eq!(parsed.last_output, 20);
        assert_eq!(parsed.total_input, 500);
        assert_eq!(parsed.total_output, 80);
        assert_eq!(parsed.last_cache_read, 0);
        assert_eq!(parsed.last_cache_write, 0);
        assert_eq!(parsed.total_cache_read, 0);
        assert_eq!(parsed.total_cache_write, 0);
    }

    #[test]
    fn test_session_tokens_default_is_all_zero() {
        let t = SessionTokens::default();
        assert_eq!(t.last_input, 0);
        assert_eq!(t.last_output, 0);
        assert_eq!(t.total_input, 0);
        assert_eq!(t.total_output, 0);
        // ADR-066: cache fields are also 0 in a default-constructed
        // SessionTokens (no LLM call recorded yet).
        assert_eq!(t.last_cache_read, 0);
        assert_eq!(t.last_cache_write, 0);
        assert_eq!(t.total_cache_read, 0);
        assert_eq!(t.total_cache_write, 0);
    }

    /// Regression: a compaction summary LLM call must NOT overwrite
    /// `last_input` with the summary's `prompt_tokens`. The summary LLM
    /// was given the full pre-compaction history as input, so its prompt
    /// size is unrepresentative of the post-compaction session state.
    /// Overwriting would inflate the displayed context usage until the
    /// next main-dialog LLM call recalibrates it.
    #[test]
    fn test_accumulate_compaction_usage_preserves_last_input() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_compaction_preserve", cfg, 0, committed)
                    .unwrap();

            // Simulate a previous main-dialog LLM call: 10_000 input, 500 output.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            let before = session.tokens().expect("tokens should be set");
            assert_eq!(before.last_input, 10_000);
            assert_eq!(before.last_output, 500);
            assert_eq!(before.total_input, 10_000);
            assert_eq!(before.total_output, 500);

            // Simulate the compaction summary LLM call: the summary was
            // generated from the full pre-compaction history, so its
            // prompt_tokens are large (much larger than the post-compaction
            // session state). Its completion_tokens count the summary output.
            let summary_prompt_tokens = 80_000;
            let summary_completion_tokens = 1_200;
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: summary_prompt_tokens,
                completion_tokens: summary_completion_tokens,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let after = session.tokens().expect("tokens should be set");
            // last_input / last_output MUST be preserved — the compaction
            // LLM's prompt is not a representative measurement of the
            // current session's input size.
            assert_eq!(
                after.last_input, 10_000,
                "accumulate_compaction_usage must preserve last_input"
            );
            assert_eq!(
                after.last_output, 500,
                "accumulate_compaction_usage must preserve last_output"
            );
            // Cumulative totals MUST still absorb the summary LLM's tokens
            // for billing/metrics parity with main-dialog calls.
            assert_eq!(
                after.total_input,
                10_000 + summary_prompt_tokens,
                "accumulate_compaction_usage must accumulate total_input"
            );
            assert_eq!(
                after.total_output,
                500 + summary_completion_tokens,
                "accumulate_compaction_usage must accumulate total_output"
            );
        });
    }

    /// Regression: `set_history_anchor` must overwrite `last_input` to the
    /// post-compaction history size so `emit_session_state()` reports the
    /// new (smaller) `usage_percent` immediately. `last_output` resets to 0
    /// because no completion event is associated with the compaction event
    /// itself; the summary's completion tokens were already counted into
    /// `total_output` by `accumulate_compaction_usage`.
    #[test]
    fn test_set_history_anchor_overwrites_last_input() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_history_anchor", cfg, 0, committed).unwrap();

            // Pre-anchor state: simulate a previous main-dialog call (last_input
            // = 10_000) followed by a compaction summary call that preserves
            // last_input.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 80_000,
                completion_tokens: 1_200,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Anchor to the post-compaction history size. Typical numbers:
            // pre-compaction history ~80K tokens, summary trims it to ~20K.
            let post_compaction_tokens: u64 = 20_000;
            session.set_history_anchor(post_compaction_tokens);

            let after = session.tokens().expect("tokens should be set");
            assert_eq!(
                after.last_input, post_compaction_tokens,
                "set_history_anchor must overwrite last_input with the post-compaction size"
            );
            assert_eq!(
                after.last_output, 0,
                "set_history_anchor must reset last_output (no completion event)"
            );
            // Cumulative totals must NOT change — anchor only updates the
            // display anchor.
            assert_eq!(after.total_input, 10_000 + 80_000);
            assert_eq!(after.total_output, 500 + 1_200);
        });
    }

    /// Regression: ordering matters — `set_history_anchor` must run AFTER
    /// `accumulate_compaction_usage` so the final `last_input` is the
    /// post-compaction history size (heuristic), not the summary LLM's
    /// pre-compaction prompt size. Simulates the exact ordering in
    /// `AgentLoop::compact_history_if_needed`.
    #[test]
    fn test_compaction_pipeline_ordering() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_compaction_order", cfg, 0, committed).unwrap();

            // 1. Last main-dialog LLM call before compaction.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 600,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // 2. Compaction summary LLM call (preserves last_input=144_000).
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 1_500,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // 3. History replace_middle_with_summary — token_count() drops
            //    to ~20K. Anchor to that.
            session.set_history_anchor(20_000);

            // 4. Next user message → main-dialog LLM call.
            //    This overwrites last_input with the real API value.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 23_500,
                completion_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let final_tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                final_tokens.last_input, 23_500,
                "final last_input must come from the most recent main-dialog call"
            );
            assert_eq!(final_tokens.last_output, 800);
            // Cumulative totals include all four events.
            assert_eq!(final_tokens.total_input, 144_000 + 144_000 + 23_500);
            assert_eq!(final_tokens.total_output, 600 + 1_500 + 800);
        });
    }

    #[test]
    fn test_model_usage_folds_attribution_and_poisons_cost() {
        // Per-model detail folding mirrors the ADR-027/066 zero-skip gate,
        // attributes by provider|model (missing → "unknown|unknown"), and
        // poisons a bucket's cost on the first priceless contribution.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "mu_fold", cfg, 0, committed.clone()).unwrap();

            // Round 1: attributed, priced call.
            session.record_llm_round(
                &UsageInfo {
                    prompt_tokens: 1_000,
                    completion_tokens: 200,
                    cache_read_tokens: 400,
                    cache_write_tokens: 60,
                    ..Default::default()
                },
                None,
                None,
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: Some(0.01),
                },
            );
            // Round 2: same bucket, price still known → cost accumulates.
            session.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 500,
                    completion_tokens: 100,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: Some(0.02),
                },
            );
            // Round 3: provider fallback (prompt = 0) without a price — the
            // zero-skip gate drops input/cache_read, and the missing price
            // poisons the bucket cost (Some(0.03) → None).
            session.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 0,
                    completion_tokens: 50,
                    cache_read_tokens: 999,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: None,
                },
            );
            // Round 4: unattributed compaction call → "unknown|unknown".
            session.accumulate_compaction_usage(
                &UsageInfo {
                    prompt_tokens: 8_000,
                    completion_tokens: 900,
                    ..Default::default()
                },
                &ModelUsageAttribution::default(),
            );

            let meta = read_session_meta(&dir.join("conversations"), "mu_fold").unwrap();
            let usage = meta.model_usage.expect("detail map persisted");
            let p1m1 = &usage["p1|m1"];
            assert_eq!(p1m1.input, 1_500);
            assert_eq!(p1m1.output, 350);
            assert_eq!(p1m1.cache_read, 400, "round-3 cache_read skipped (prompt=0)");
            assert_eq!(p1m1.cache_write, 60);
            assert_eq!(p1m1.cost, None, "a priceless contribution poisons the bucket cost");
            let unk = &usage["unknown|unknown"];
            assert_eq!(unk.input, 8_000);
            assert_eq!(unk.output, 900);
            assert_eq!(unk.cost, None);

            // Σ detail == tokens totals — the store's diff invariant.
            let t = meta.tokens.expect("totals set");
            assert_eq!(p1m1.input + unk.input, t.total_input);
            assert_eq!(p1m1.output + unk.output, t.total_output);
            assert_eq!(p1m1.cache_read + unk.cache_read, t.total_cache_read);
            assert_eq!(p1m1.cache_write + unk.cache_write, t.total_cache_write);

            // Resume hydrates the map; the next attributed round keeps
            // folding into the existing buckets.
            session.close().await.unwrap();
            let (resumed, _config_rx, _state_rx) =
                ConversationSession::resume(&dir, "mu_fold", committed).unwrap();
            resumed.accumulate_llm_usage(
                &UsageInfo {
                    prompt_tokens: 100,
                    completion_tokens: 10,
                    ..Default::default()
                },
                &ModelUsageAttribution {
                    provider_id: Some("p1"),
                    model_id: Some("m1"),
                    cost_delta: None,
                },
            );
            let after = resumed.build_meta();
            let usage = after.model_usage.expect("map survives resume");
            assert_eq!(usage["p1|m1"].input, 1_600);
            assert_eq!(usage["p1|m1"].cost, None, "poison stays poisoned");
        });
    }

    #[test]
    fn test_estimate_call_cost_requires_prices_and_gates_zero_prompt() {
        let priced = acowork_core::protocol::ModelCostInfo {
            input_per_million: Some(3.0),
            output_per_million: Some(15.0),
        };
        // ADR-027 zero-skip mirror: prompt_tokens == 0 bills no input.
        let cost = estimate_call_cost(
            Some(&priced),
            &UsageInfo { prompt_tokens: 0, completion_tokens: 1_000, ..Default::default() },
        )
        .unwrap();
        assert!((cost - 0.015).abs() < 1e-12);
        let cost = estimate_call_cost(
            Some(&priced),
            &UsageInfo { prompt_tokens: 1_000_000, completion_tokens: 1_000_000, ..Default::default() },
        )
        .unwrap();
        assert!((cost - 18.0).abs() < 1e-12);
        // Half-priced or missing tables fold as "unknown", never 0.
        let half = acowork_core::protocol::ModelCostInfo {
            input_per_million: Some(3.0),
            output_per_million: None,
        };
        assert!(estimate_call_cost(Some(&half), &UsageInfo::default()).is_none());
        assert!(estimate_call_cost(None, &UsageInfo::default()).is_none());
    }

    #[test]
    fn test_session_meta_parses_without_model_usage() {
        // Meta written before the per-model breakdown existed must still
        // deserialize (serde default → None), the same contract as `tokens`.
        let old_json = r#"{"version":3,"session_id":"pre_mu","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(meta.model_usage, None);
    }

    #[test]
    fn test_session_meta_tokens_field_default_to_none() {
        // ADR-027: backward compatibility — pre-ADR-027 meta files have no
        // `tokens` field; they should deserialize with `tokens: None`.
        let old_json = r#"{"version":2,"session_id":"pre027","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(meta.tokens, None);
    }

    #[test]
    fn test_session_meta_serde_roundtrip() {
        // ADR-024: full round-trip with SessionMeta fields.
        let meta = SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: CONVERSATION_FORMAT_VERSION,
            session_id: "roundtrip_test".to_string(),
            agent_id: "com.test".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            initiator: None,
            visibility: None,
            title: Some("Test session".to_string()),
            workspace_id: None,
            model: Some("gpt-4".to_string()),
            provider: Some("openai".to_string()),
            account_id: None,
            reasoning_effort: None,
            temperature: Some(0.7),
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 5,
            last_active_at: "2026-01-01T00:00:00Z".to_string(),
            tokens: Some(SessionTokens {
                last_input: 45_000,
                last_output: 1_200,
                total_input: 120_000,
                total_output: 3_400,
                last_cache_read: 8_000,
                last_cache_write: 1_500,
                total_cache_read: 22_000,
                total_cache_write: 4_000,
            }),
            llm_call_counter: Some(7),
            perf: Some(SessionPerf {
                tps_sum: 402.5,
                tps_samples: 7,
                ttft_ms_sum: 2170.0,
                ttft_ms_samples: 7,
            }),
            model_ratio: None,
            last_compaction_offset: None,
            corrupted: false,
        chat_session_id: None,
            model_usage: None,
            title_source: None,
        };
        let json = serde_json::to_string(&meta).unwrap();
        let parsed: SessionMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.llm_call_counter, Some(7));
        // The accumulator round-trips as sum + count, and the derived means
        // are what the UI reads.
        assert_eq!(parsed.perf.as_ref().and_then(|p| p.avg_tps()), Some(57.5));
        assert_eq!(
            parsed.perf.as_ref().and_then(|p| p.avg_ttft_ms()),
            Some(310.0)
        );
        assert_eq!(
            parsed.tokens,
            Some(SessionTokens {
                last_input: 45_000,
                last_output: 1_200,
                total_input: 120_000,
                total_output: 3_400,
                last_cache_read: 8_000,
                last_cache_write: 1_500,
                total_cache_read: 22_000,
                total_cache_write: 4_000,
            })
        );
        assert_eq!(parsed.last_compaction_offset, None);
        assert_eq!(parsed.version, CONVERSATION_FORMAT_VERSION);
        assert_eq!(parsed.model.as_deref(), Some("gpt-4"));
    }

    // ── ADR-066: SessionTokens cache accumulation tests ────────────

    /// Two reliable calls accumulate cache_read + cache_write via
    /// saturating_add.  Per-turn (`last_cache_*`) tracks the most
    /// recent call's raw Provider values.
    #[test]
    fn test_accumulate_llm_usage_accumulates_cache_tokens() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_basic", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                cache_read_tokens: 400,  // Anthropic-style cache hit
                cache_write_tokens: 200, // Anthropic-style cache write
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 3_500,
                completion_tokens: 450,
                cache_read_tokens: 1_200,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session
                .tokens()
                .expect("tokens should be set after 2 calls");
            // Per-turn: most recent raw Provider value.
            assert_eq!(tokens.last_cache_read, 1_200);
            assert_eq!(tokens.last_cache_write, 0);
            // Cumulative: saturating_add.
            assert_eq!(tokens.total_cache_read, 1_600);
            assert_eq!(tokens.total_cache_write, 200);
            // Sanity: in/out unchanged.
            assert_eq!(tokens.total_input, 4_500);
            assert_eq!(tokens.total_output, 650);
        });
    }

    /// Provider-fallback semantics: a zero-input call must NOT add to
    /// `total_cache_read` (the same zero-skip gate as `total_input`),
    /// but `total_cache_write` IS always accumulated — Anthropic cache
    /// writes are real, billable events independent of the regular
    /// input count.
    #[test]
    fn test_accumulate_llm_usage_cache_zero_input_skip() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_zero", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1_000,
                completion_tokens: 100,
                cache_read_tokens: 300,
                cache_write_tokens: 50,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            // Provider fallback: prompt=0, but a (bogus) cache_write
            // is still recorded as-is.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 0,
                completion_tokens: 50,
                cache_read_tokens: 999, // should be skipped
                cache_write_tokens: 30, // should be added
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 2_000,
                completion_tokens: 80,
                cache_read_tokens: 800,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            // cache_read: 300 + 800 = 1_100 (999 skipped due to zero-input gate)
            assert_eq!(
                tokens.total_cache_read, 1_100,
                "cache_read follows the same zero-skip gate as total_input"
            );
            // cache_write: 50 + 30 + 0 = 80 (always accumulated)
            assert_eq!(
                tokens.total_cache_write, 80,
                "cache_write is always accumulated regardless of input"
            );
        });
    }

    /// Saturating overflow on cache counters — mirror of the existing
    /// overflow test for in/out.  Near-u64::MAX `cache_write_tokens`
    /// must not panic.
    #[test]
    fn test_accumulate_llm_usage_cache_saturating_overflow() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_cache_overflow", cfg, 0, committed)
                    .unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 0,
                cache_read_tokens: u64::MAX,
                cache_write_tokens: u64::MAX,
                ..Default::default()
            }, &ModelUsageAttribution::default());
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 1,
                completion_tokens: 0,
                cache_read_tokens: 5,
                cache_write_tokens: 7,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            assert_eq!(
                tokens.total_cache_read,
                u64::MAX,
                "saturating_add caps total_cache_read at u64::MAX"
            );
            assert_eq!(
                tokens.total_cache_write,
                u64::MAX,
                "saturating_add caps total_cache_write at u64::MAX"
            );
        });
    }

    /// `accumulate_compaction_usage` must NOT pollute the per-turn
    /// `last_cache_*` snapshot — the compaction LLM was given the
    /// full pre-compaction history, so its cache figures are
    /// unrepresentative of the post-compaction state.
    ///
    /// Cumulative `total_cache_*` are still accumulated for parity
    /// with in/out (the tokens really were spent on a meta-call).
    #[test]
    fn test_accumulate_compaction_usage_preserves_last_cache_but_accumulates_total() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_acc_compaction_cache", cfg, 0, committed)
                    .unwrap();

            // Main-dialog LLM call establishes the per-turn baseline.
            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                cache_read_tokens: 4_000,
                cache_write_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Compaction LLM call: huge prompt, big cache hit — must NOT
            // overwrite `last_cache_*` (otherwise the next push would
            // show inflated cache numbers until the next main call).
            session.accumulate_compaction_usage(&UsageInfo {
                prompt_tokens: 144_000,
                completion_tokens: 2_000,
                cache_read_tokens: 100_000,
                cache_write_tokens: 0,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            let tokens = session.tokens().expect("tokens should be set");
            // last_cache_* preserved from the pre-compaction call.
            assert_eq!(tokens.last_cache_read, 4_000);
            assert_eq!(tokens.last_cache_write, 800);
            // total_cache_* accumulated.
            assert_eq!(tokens.total_cache_read, 104_000);
            assert_eq!(tokens.total_cache_write, 800);
        });
    }

    /// `set_history_anchor` must NOT reset cumulative cache totals
    /// (they are Provider-reported, not local history estimates), and
    /// must zero `last_cache_*` in lock-step with `last_output = 0`
    /// (there is no fresh per-turn cache breakdown until the next
    /// `accumulate_llm_usage` call).
    #[test]
    fn test_set_history_anchor_preserves_total_cache_zeros_last_cache() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let dir = temp_dir.path().to_path_buf();
            let cfg = SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            };
            let committed = Arc::new(AtomicUsize::new(0));
            let (session, _config_rx, _state_rx) =
                ConversationSession::new(&dir, "tok_anchor_cache", cfg, 0, committed).unwrap();

            session.accumulate_llm_usage(&UsageInfo {
                prompt_tokens: 10_000,
                completion_tokens: 500,
                cache_read_tokens: 4_000,
                cache_write_tokens: 800,
                ..Default::default()
            }, &ModelUsageAttribution::default());

            // Anchor to post-compaction history size.
            session.set_history_anchor(3_500);

            let tokens = session.tokens().expect("tokens should be set");
            // total_cache_* preserved.
            assert_eq!(tokens.total_cache_read, 4_000);
            assert_eq!(tokens.total_cache_write, 800);
            // last_cache_* zeroed — there is no "current call" snapshot.
            assert_eq!(tokens.last_cache_read, 0);
            assert_eq!(tokens.last_cache_write, 0);
            // last_input still overwritten by the anchor (existing behavior).
            assert_eq!(tokens.last_input, 3_500);
            assert_eq!(tokens.last_output, 0);
        });
    }

    /// `scan_sessions_async` returns 4-tuple agent totals.  Two sessions
    /// with non-zero cache totals must aggregate correctly into the
    /// `(input, output, cache_read, cache_write)` tuple.  Cache fields
    /// default to 0 in legacy meta files (older Runtime), so old
    /// sessions contribute 0 — not undefined.
    #[test]
    fn test_scan_sessions_async_aggregates_cache_totals() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let temp_dir = TempDir::new().unwrap();
        rt.block_on(async {
            let conv_dir = temp_dir.path().join("conversations");
            std::fs::create_dir_all(&conv_dir).unwrap();

            let base = SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 3,
                session_id: String::new(),
                agent_id: "com.test".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                initiator: None,
                visibility: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                todos: None,
                tool_policy: None,
                message_count: 5,
                last_active_at: "2026-01-02T00:00:00Z".to_string(),
                tokens: None,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                corrupted: false,
            chat_session_id: None,
                model_usage: None,
                title_source: None,
            };

            // Session A: full cache breakdown.
            let meta_a = SessionMeta {
                aware_users: Vec::new(),
                session_id: "scan_cache_a".to_string(),
                tokens: Some(SessionTokens {
                    last_input: 1000,
                    last_output: 200,
                    total_input: 1000,
                    total_output: 200,
                    last_cache_read: 400,
                    last_cache_write: 100,
                    total_cache_read: 400,
                    total_cache_write: 100,
                }),
                ..base.clone()
            };
            write_session_meta(&conv_dir, &meta_a).unwrap();

            // Session B: legacy meta (cache fields default to 0).
            let meta_b = SessionMeta {
                aware_users: Vec::new(),
                session_id: "scan_cache_b".to_string(),
                created_at: "2026-01-03T00:00:00Z".to_string(),
                last_active_at: "2026-01-04T00:00:00Z".to_string(),
                tool_policy: None,
                message_count: 3,
                tokens: Some(SessionTokens {
                    last_input: 500,
                    last_output: 100,
                    total_input: 500,
                    total_output: 100,
                    last_cache_read: 0,
                    last_cache_write: 0,
                    total_cache_read: 0,
                    total_cache_write: 0,
                }),
                ..base.clone()
            };
            write_session_meta(&conv_dir, &meta_b).unwrap();

            let join = scan_sessions_async(conv_dir, None, None, SessionScope::Unfiltered);
            let (sessions, _total, (agent_in, agent_out, agent_cr, agent_cw)) = join.await.unwrap();

            assert_eq!(sessions.len(), 2);
            assert_eq!(
                agent_in, 1500,
                "total_input aggregated across both sessions"
            );
            assert_eq!(agent_out, 300, "total_output aggregated");
            assert_eq!(
                agent_cr, 400,
                "total_cache_read aggregated; legacy session contributes 0"
            );
            assert_eq!(
                agent_cw, 100,
                "total_cache_write aggregated; legacy session contributes 0"
            );
        });
    }

    #[test]
    fn test_session_meta_fields_default_to_none() {
        // ADR-024: old JSON without optional fields defaults correctly.
        let old_json = r#"{"version":2,"session_id":"old","agent_id":"com.test","created_at":"2026-01-01T00:00:00Z","last_active_at":"2026-01-01T00:00:00Z","message_count":0,"corrupted":false}"#;
        let meta: SessionMeta = serde_json::from_str(old_json).unwrap();
        assert_eq!(
            meta.tokens, None,
            "old JSON without tokens field should default to None"
        );
        assert_eq!(meta.model, None);
        assert_eq!(meta.provider, None);
        assert_eq!(
            meta.todos, None,
            "pre-ADR-060 JSON without todos field should default to None"
        );
    }

    #[test]
    fn test_todos_persist_across_resume() {
        // ADR-060 §6.1: the todo snapshot survives a session restart —
        // `set_todos` writes meta immediately (metadata-mutation policy,
        // no cooldown swallow even right after `new`), and `resume`
        // hydrates it back into the session.
        let temp_dir = TempDir::new().unwrap();
        let sid = "20260503_090000_todos";
        let committed = Arc::new(AtomicUsize::new(0));

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            committed,
        )
        .unwrap();

        let items = vec![
            TodoItem {
                id: "t1".to_string(),
                content: "First task".to_string(),
                status: crate::agent::session_state::TodoStatus::InProgress,
            },
            TodoItem {
                id: "t2".to_string(),
                content: "Second task".to_string(),
                status: crate::agent::session_state::TodoStatus::Pending,
            },
        ];
        session.set_todos(&items);

        // Restart: a fresh session resumes from the persisted meta file.
        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed.todos(),
            Some(items),
            "todos must be restored from meta after session restart"
        );

        // Clearing the list also persists: an emptied todo list resumes as None.
        resumed.set_todos(&[]);
        let (resumed2, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed2.todos(),
            None,
            "emptied todo list must persist as None"
        );
    }

    /// Per-session tool narrowing survives a restart, and clearing it
    /// returns the session to "inherit the agent layer" rather than leaving
    /// an empty override behind. The second half is the one that matters:
    /// `write_meta` persists the whole row from in-memory state, so a field
    /// the session does not carry would be erased by the next unrelated meta
    /// write — this asserts it is carried.
    #[test]
    fn test_tool_policy_persists_across_resume() {
        use acowork_core::session_meta::SessionToolPolicy;

        let temp_dir = TempDir::new().unwrap();
        let sid = "20260503_090000_tool_policy";
        let committed = Arc::new(AtomicUsize::new(0));

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            SessionConfig {
                agent_id: "com.test".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            committed,
        )
        .unwrap();

        // A fresh session inherits the agent layer.
        assert_eq!(session.tool_policy(), None);

        let mut policy = SessionToolPolicy::default();
        policy.disabled_builtin_tools.insert("web_fetch".to_string());
        policy.disabled_mcp_servers.insert("playwright".to_string());
        policy
            .disabled_mcp_tools
            .entry("pm".to_string())
            .or_default()
            .insert("pm_submit_task".to_string());
        session.set_tool_policy(Some(policy.clone()));

        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            resumed.tool_policy(),
            Some(policy),
            "tool policy must be restored from meta after session restart"
        );

        // An unrelated meta write must not drop the override.
        resumed.set_user_title("renamed");
        let (resumed_after_title, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert!(
            resumed_after_title.tool_policy().is_some(),
            "a title write must not erase the tool policy"
        );

        // Clearing persists as None (= inherit), and an all-empty policy is
        // normalised to the same state.
        resumed_after_title.set_tool_policy(Some(SessionToolPolicy::default()));
        let (cleared, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(
            cleared.tool_policy(),
            None,
            "an empty policy must persist as None (inherit the agent layer)"
        );
    }

    /// M2: "a human rename wins" is a **persisted fact**, not a timing
    /// convention.
    ///
    /// Gating the automatic title path on "does a title exist" only holds
    /// inside one process lifetime: after a restart the resume path seeds the
    /// title from `SessionMeta` and the next turn spawns the title task again.
    /// `title_source` is what tells that task the field belongs to a human, so
    /// it has to come back from disk — an in-memory flag would be forgotten by
    /// exactly the event (restart) it is supposed to survive.
    #[test]
    fn a_user_rename_outlives_a_restart_and_closes_the_automatic_path() {
        let temp_dir = TempDir::new().unwrap();
        let sid = "20261124_104538_2cf37c";
        let cfg = || SessionConfig {
            agent_id: "com.test".to_string(),
            workspace_id: None,
            model: None,
            provider: None,
        };

        let (session, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid,
            cfg(),
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        // The automatic path titles the session once, from its first turn.
        assert!(session.set_generated_title("第一条消息"));
        assert_eq!(
            session.title_source(),
            TitleSource::Generated
        );
        // A human renames it.
        assert!(session.set_user_title("分支出重构"));
        drop(session);

        // Restart: everything the rule needs must come back from disk.
        let (resumed, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert_eq!(resumed.title().as_deref(), Some("分支出重构"));
        assert_eq!(
            resumed.title_source(),
            TitleSource::User
        );
        assert!(
            !resumed.set_generated_title("迟到的自动标题"),
            "the automatic path is closed to a renamed session for good"
        );
        assert_eq!(resumed.title().as_deref(), Some("分支出重构"));

        // The other side of the same rule: a session that was never titled can
        // still be titled after a restart — the gate must not freeze the
        // automatic path for everyone.
        let sid2 = "20261124_110000_aaaaaa";
        let (untitled, _cfg_rx, _state_rx) = ConversationSession::new(
            temp_dir.path(),
            sid2,
            cfg(),
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        assert_eq!(untitled.title(), None);
        drop(untitled);
        let (resumed_untitled, _cfg_rx, _state_rx) =
            ConversationSession::resume(temp_dir.path(), sid2, Arc::new(AtomicUsize::new(0)))
                .unwrap();
        assert!(
            resumed_untitled.set_generated_title("重启后生成"),
            "an untitled session is still the automatic path's to name"
        );
        assert_eq!(
            resumed_untitled.title_source(),
            TitleSource::Generated
        );
    }

    // ── raw-entry pagination tests ───────────────────────────────
    //
    // Both `offset` and `limit` are in raw-entry units (one JSONL line
    // each).  Display-group collapsing (think + tool_call + tool_result
    // → 1 chip) is a **frontend UI abstraction** and is not tested
    // here.  See `displayMessages` in `ChatPanel.tsx`.

    /// Helper: write a JSONL file with entries (ADR-024: no metadata header).
    fn write_test_jsonl(dir: &TempDir, session_id: &str, entries: &[ConversationEntry]) -> PathBuf {
        let conv_dir = dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let file_path = conv_dir.join(format!("{}.jsonl", session_id));
        let mut file = std::fs::File::create(&file_path).unwrap();
        // ADR-024: no metadata header — entries start at line 0.
        for e in entries {
            serde_json::to_writer(&mut file, e).unwrap();
            writeln!(file).unwrap();
        }
        file_path
    }

    fn make_entry(id: &str, role: &str, content: &str) -> ConversationEntry {
        ConversationEntry {
            id: id.to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            role: role.to_string(),
            content: content.to_string(),
            metadata: None,
            kind: None,
        }
    }

    #[test]
    fn read_first_user_message_skips_non_user_and_internal_rows() {
        // Title generation must describe the FIRST real user turn: session-init
        // system rows and internal runtime nudges are not user input.
        let dir = TempDir::new().unwrap();
        let mut nudge = make_entry("nudge", "user", "budget nudge");
        nudge.metadata = Some(serde_json::json!({ "internal": true }));
        let entries = vec![
            make_entry("sys", "system", "session init"),
            nudge,
            make_entry("u1", "user", "第一条用户消息"),
            make_entry("a1", "assistant", "reply"),
            make_entry("u2", "user", "第二条用户消息"),
        ];
        let path = write_test_jsonl(&dir, "first-user", &entries);

        assert_eq!(
            read_first_user_message(&path).as_deref(),
            Some("第一条用户消息"),
            "must return the first real user row, not the internal nudge"
        );
    }

    #[test]
    fn the_title_seed_prefers_the_human_display_over_the_envelope() {
        // An agent-origin first turn: the row body is the machine envelope, and
        // `metadata.intent.summary` is the sentence the Chat block already shows.
        // Titling the session from the envelope made an exec tab read
        // `[intent:2f3c…:analyze] …`.
        let dir = TempDir::new().unwrap();
        let mut agent_turn = make_entry("u1", "user", "[intent:inst-a:analyze] {\"title\":\"x\"}");
        agent_turn.metadata = Some(serde_json::json!({
            "round_id": "r:u1",
            "intent": { "origin": "request", "action": "analyze", "summary": "审计 usecase 分层", "body": "…" }
        }));
        let entries = vec![
            make_entry("sys", "system", "session init"),
            agent_turn,
            make_entry("a1", "assistant", "reply"),
        ];
        let path = write_test_jsonl(&dir, "title-seed", &entries);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary.as_deref(), Some("审计 usecase 分层"));
        assert_eq!(turn.title_seed(), Some("审计 usecase 分层"));
        // The envelope is still there — the model's copy, not the title's.
        assert!(turn.body.starts_with("[intent:inst-a:analyze]"));

        // A human first turn has no display projection: the title falls back to
        // the row body, i.e. exactly today's behaviour.
        let human = vec![make_entry("u1", "user", "修复分页")];
        let path = write_test_jsonl(&dir, "title-seed-human", &human);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary, None);
        assert_eq!(turn.title_seed(), Some("修复分页"));
    }

    #[test]
    fn a_first_turn_with_nothing_to_name_has_no_title_seed() {
        // A session opened by uploading files without typing: the body holds
        // attachment context, not words. The caller falls back to the current
        // message rather than titling the tab with whitespace.
        let dir = TempDir::new().unwrap();
        let mut blank = make_entry("u1", "user", "  
 ");
        blank.metadata = Some(serde_json::json!({
            "intent": { "origin": "request", "action": "analyze", "summary": " ", "body": "
" }
        }));
        let path = write_test_jsonl(&dir, "title-seed-blank", &[blank]);
        let turn = read_first_user_turn(&path).expect("first user turn");
        assert_eq!(turn.display_summary, None, "whitespace is not a projection");
        assert_eq!(turn.title_seed(), None);
    }

    #[test]
    fn read_first_user_message_returns_none_without_a_user_row() {
        let dir = TempDir::new().unwrap();
        let path = write_test_jsonl(&dir, "no-user", &[make_entry("a1", "assistant", "reply")]);
        assert_eq!(read_first_user_message(&path), None);

        // A missing file (brand-new session) is a clean `None`, not an error.
        assert_eq!(
            read_first_user_message(&dir.path().join("conversations").join("missing.jsonl")),
            None
        );
    }

    #[test]
    fn is_internal_only_for_internal_marker() {
        let mut e = make_entry("1", "user", "hello");
        assert!(!e.is_internal(), "no metadata → not internal");

        e.metadata = Some(serde_json::json!({ "tool_name": "echo" }));
        assert!(!e.is_internal(), "unrelated metadata → not internal");

        e.metadata = Some(serde_json::json!({ "internal": false }));
        assert!(!e.is_internal(), "explicit false → not internal");

        e.metadata = Some(serde_json::json!({ "internal": true }));
        assert!(e.is_internal(), "internal:true → internal");

        // The marker is the exact shape `append_internal_message` writes.
        assert_eq!(META_KEY_INTERNAL, "internal");
        let mut meta = serde_json::Map::new();
        meta.insert(META_KEY_INTERNAL.to_string(), serde_json::Value::Bool(true));
        e.metadata = Some(serde_json::Value::Object(meta));
        assert!(e.is_internal());
    }

    #[test]
    fn raw_limit_returns_first_n_raw_entries() {
        // 10 raw entries; limit=3 → first 3 entries (chronological order).
        // ADR-050: forward semantics — offset=0 anchors at the OLDEST end.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=10)
            .map(|i| {
                make_entry(
                    &i.to_string(),
                    if i % 2 == 0 { "assistant" } else { "user" },
                    &format!("m{}", i),
                )
            })
            .collect();
        let path = write_test_jsonl(&dir, "sess-raw-limit", &entries);

        let page = read_messages_paginated(&path, 0, 3, false).unwrap();
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.total, 10);
        assert_eq!(page.messages[0].content, "m1");
        assert_eq!(page.messages[1].content, "m2");
        assert_eq!(page.messages[2].content, "m3");
    }

    #[test]
    fn raw_from_tail_returns_last_n_raw_entries() {
        // 10 raw entries; from_tail=true, limit=3 → last 3 entries.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=10)
            .map(|i| {
                make_entry(
                    &i.to_string(),
                    if i % 2 == 0 { "assistant" } else { "user" },
                    &format!("m{}", i),
                )
            })
            .collect();
        let path = write_test_jsonl(&dir, "sess-raw-tail", &entries);

        let page = read_messages_paginated(&path, 0, 3, true).unwrap();
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.total, 10);
        // from_tail returns the last 3 entries: m8, m9, m10.
        assert_eq!(page.offset, 7, "tail offset = total - limit");
        assert_eq!(page.messages[0].content, "m8");
        assert_eq!(page.messages[1].content, "m9");
        assert_eq!(page.messages[2].content, "m10");
    }

    #[test]
    fn raw_offset_pagination_arithmetic() {
        // ADR-050: forward semantics — page_n = read(offset = n * limit, limit)
        // returns entries [n*limit, (n+1)*limit).  Every page exposes
        // exactly `limit` raw entries (no group boundary alignment), and
        // the union of all pages covers the whole file.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (1..=12)
            .map(|i| make_entry(&i.to_string(), "user", &format!("e{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-paginate", &entries);

        let p0 = read_messages_paginated(&path, 0, 5, false).unwrap();
        assert_eq!(p0.messages.len(), 5);
        assert_eq!(p0.messages.first().unwrap().content, "e1");
        assert_eq!(p0.messages.last().unwrap().content, "e5");

        let p1 = read_messages_paginated(&path, 5, 5, false).unwrap();
        assert_eq!(p1.messages.len(), 5);
        assert_eq!(p1.messages.first().unwrap().content, "e6");
        assert_eq!(p1.messages.last().unwrap().content, "e10");

        let p2 = read_messages_paginated(&path, 10, 5, false).unwrap();
        assert_eq!(p2.messages.len(), 2, "tail page only has 2 entries left");
        assert_eq!(p2.messages.first().unwrap().content, "e11");
        assert_eq!(p2.messages.last().unwrap().content, "e12");

        // Union of pages = whole file. Sort with a numeric-aware comparator
        // so the assertion reads the natural order (`e1..e12`), not the
        // lexicographic order (`e1, e10, e11, e12, e2, ...`).
        let mut all: Vec<&str> = p0
            .messages
            .iter()
            .chain(&p1.messages)
            .chain(&p2.messages)
            .map(|e| e.content.as_str())
            .collect();
        all.sort_by_key(|s| s.trim_start_matches('e').parse::<u32>().unwrap());
        let expected: Vec<String> = (1..=12).map(|i| format!("e{}", i)).collect();
        assert_eq!(all, expected.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    }

    #[test]
    fn raw_offset_past_total_returns_empty() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
        ];
        let path = write_test_jsonl(&dir, "sess-empty-page", &entries);

        let page = read_messages_paginated(&path, 100, 5, false).unwrap();
        assert_eq!(page.messages.len(), 0);
        assert_eq!(page.total, 2);
        assert_eq!(page.limit, 0);
    }

    #[test]
    fn raw_limit_exceeds_total_returns_all() {
        // limit=50 on a 4-entry file must return all 4 entries —
        // the frontend default of 50 should always comfortably cover
        // any new session.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
            make_entry("3", "user", "u2"),
            make_entry("4", "assistant", "a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-under-limit", &entries);

        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page.messages.len(), 4);
        assert_eq!(page.total, 4);
        assert_eq!(page.limit, 4);
    }

    #[test]
    fn raw_pagination_does_not_hide_user_messages_in_tool_heavy_session() {
        // Regression: with `limit=50` raw entries (frontend default),
        // a session of 1 user + 60 tool rows + 1 assistant = 62 raw
        // entries must surface the user message (which lives at idx 0,
        // well within the default page).  We verify two regimes:
        //   (a) Forward offset=0, limit=50: returns the FIRST 50 entries
        //       (idx 0..50) — user message MUST be in there.
        //   (b) Forward offset=50, limit=50: returns entries [50..62) —
        //       idx 50..61 (the tail 12 entries), user message MUST NOT.
        let dir = TempDir::new().unwrap();
        let mut entries = vec![make_entry("1", "user", "user-msg")];
        for i in 0..20 {
            entries.push(make_entry(
                &format!("t{}", i * 3 + 2),
                "thought",
                &format!("think-{}", i),
            ));
            entries.push(make_entry(
                &format!("c{}", i * 3 + 3),
                "tool_call",
                &format!("call-{}", i),
            ));
            entries.push(make_entry(
                &format!("r{}", i * 3 + 4),
                "tool_result",
                &format!("result-{}", i),
            ));
        }
        entries.push(make_entry("last", "assistant", "final-reply"));
        assert_eq!(entries.len(), 62);
        let path = write_test_jsonl(&dir, "sess-tool-heavy", &entries);

        // Page 1: first 50 raw entries (idx 0..50).  Includes user-msg.
        let page1 = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page1.messages.len(), 50);
        assert_eq!(page1.total, 62);
        assert!(
            page1
                .messages
                .iter()
                .any(|m| m.role == "user" && m.content == "user-msg"),
            "page 1 (offset=0, limit=50) MUST include the user message at idx 0"
        );

        // Page 2: forward offset=50 → entries [50..62), idx 50..61 (12 entries).
        let page2 = read_messages_paginated(&path, 50, 50, false).unwrap();
        assert_eq!(page2.messages.len(), 12);
        assert!(
            !page2.messages.iter().any(|m| m.content == "user-msg"),
            "page 2 (idx 50..62) must NOT include the user message (it's at idx 0)"
        );
        // The last entry of the tail is the final assistant reply.
        assert_eq!(
            page2.messages.last().unwrap().content,
            "final-reply",
            "page 2 ends on the final assistant reply"
        );
    }

    fn make_compaction_entry(id: &str, summary: &str) -> ConversationEntry {
        ConversationEntry {
            id: id.to_string(),
            ts: chrono::Utc::now().to_rfc3339(),
            role: "system".to_string(),
            content: summary.to_string(),
            metadata: Some(serde_json::json!({
                "compacted_from_id": "first-id",
                "compacted_to_id": "last-id",
                "level": 1,
                "model": "test-model",
                "before_tokens": 1000u64,
                "after_tokens": 200u64,
            })),
            kind: Some(ENTRY_KIND_COMPACTION.to_string()),
        }
    }

    #[test]
    fn pagination_shows_full_history_with_compaction() {
        // 4 pre-compaction entries + compaction marker + 2 post-compaction entries.
        // Display path must show ALL entries — compaction boundary is only
        // enforced on the context path (restorer), not the display path.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_entry("3", "user", "old-u2"),
            make_entry("4", "assistant", "old-a2"),
            make_compaction_entry("5", "<summary>compacted old-u1..old-a2</summary>"),
            make_entry("6", "user", "new-u3"),
            make_entry("7", "assistant", "new-a3"),
        ];
        let path = write_test_jsonl(&dir, "sess-compaction", &entries);

        // limit large enough to span the entire file in raw entries
        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        // Expect: all 7 entries (4 pre-compaction + compaction + 2 post-compaction)
        assert_eq!(
            page.messages.len(),
            7,
            "display path must show full history"
        );
        assert_eq!(page.total, 7);

        // Pre-compaction content must appear.
        assert!(
            page.messages.iter().any(|m| m.content == "old-u1"),
            "pre-compaction history must be visible in display path"
        );

        // Compaction marker must appear at the correct position (index 4).
        assert_eq!(
            page.messages[4].kind.as_deref(),
            Some(ENTRY_KIND_COMPACTION),
            "compaction marker must be at index 4"
        );

        // Post-compaction content must appear.
        assert_eq!(page.messages[5].content, "new-u3");
        assert_eq!(page.messages[6].content, "new-a3");
    }

    #[test]
    fn pagination_cursor_walks_forward_through_compaction_boundary() {
        // ADR-050 forward semantics: pagination cursor walks from the
        // oldest end forward (`offset += limit`).  Tight limit so the first
        // page does NOT include the tail of the conversation; the second
        // page (offset=2, limit=50) covers the remaining 5 entries,
        // crossing the compaction boundary.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_compaction_entry("3", "<summary>...</summary>"),
            make_entry("4", "user", "new-u2"),
            make_entry("5", "assistant", "new-a2"),
            make_entry("6", "user", "new-u3"),
            make_entry("7", "assistant", "new-a3"),
        ];
        let path = write_test_jsonl(&dir, "sess-cap-boundary", &entries);

        // Page 1: oldest 2 raw entries (old-u1, old-a1).
        let page1 = read_messages_paginated(&path, 0, 2, false).unwrap();
        assert_eq!(page1.messages.len(), 2);
        assert_eq!(page1.messages[0].content, "old-u1");
        assert_eq!(page1.messages[1].content, "old-a1");

        // Page 2: forward offset=2 → entries [2..7) = 5 entries (compaction,
        // new-u2..new-a3), crossing the compaction boundary.
        let page2 = read_messages_paginated(&path, 2, 50, false).unwrap();
        assert_eq!(page2.messages.len(), 5, "5 entries after the first 2");
        assert!(
            page2
                .messages
                .iter()
                .any(|m| m.kind.as_deref() == Some(ENTRY_KIND_COMPACTION)),
            "page 2 must include the compaction marker"
        );
        assert!(
            page2.messages.iter().any(|m| m.content.starts_with("new-")),
            "page 2 must include post-compaction history"
        );
        // page2 covers everything from idx 2 to the end: union with page1
        // = the whole file.
        assert_eq!(page2.total, 7);
        assert_eq!(page2.offset + page2.limit as u64, page2.total);
    }

    #[test]
    fn forward_pagination_with_stale_cursor() {
        // Forward pagination with a stale cursor pointing at offset 0
        // (below the data section start). The cursor is clamped to 0,
        // and all entries including pre-compaction history are returned.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "old-u1"),
            make_entry("2", "assistant", "old-a1"),
            make_compaction_entry("3", "<summary>...</summary>"),
            make_entry("4", "user", "new-u2"),
            make_entry("5", "assistant", "new-a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-forward-clamp", &entries);

        // offset=0 anchors at the OLDEST entry (clamped).
        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        // Expect: all 5 entries (old-u1, old-a1, compaction, new-u2, new-a2)
        assert_eq!(
            page.messages.len(),
            5,
            "forward pagination must show full history"
        );
        assert!(
            page.messages
                .iter()
                .any(|m| m.kind.as_deref() == Some(ENTRY_KIND_COMPACTION)),
            "compaction marker must appear"
        );
        assert!(
            page.messages.iter().any(|m| m.content.starts_with("old-")),
            "pre-compaction history must be visible in forward pagination"
        );
    }

    #[test]
    fn pagination_without_compaction_is_unchanged() {
        // Regression: existing behavior (no compaction in file) must be preserved.
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "u1"),
            make_entry("2", "assistant", "a1"),
            make_entry("3", "user", "u2"),
            make_entry("4", "assistant", "a2"),
        ];
        let path = write_test_jsonl(&dir, "sess-no-compaction", &entries);

        let page = read_messages_paginated(&path, 0, 50, false).unwrap();
        assert_eq!(page.messages.len(), 4);
        assert_eq!(page.total, 4);
    }

    /// Build a StreamingStateMap with a single streaming line for `session_id`.
    fn make_streaming_map(
        session_id: &str,
        line_number: usize,
        role: &str,
        content: &str,
    ) -> StreamingStateMap {
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        map.write().unwrap().insert(
            session_id.to_string(),
            StreamingLine {
                line_number,
                role: role.to_string(),
                message_id: uuid::Uuid::new_v4().to_string(),
                accumulated_content: content.to_string(),
                started_at: chrono::Utc::now().to_rfc3339(),
                started_at_ms: chrono::Utc::now().timestamp_millis(),
                interleaved: None,
            },
        );
        map
    }

    /// ADR-022: streaming delta uses the requested `line_char_offset` when the
    /// frontend is already caught up to this streaming line's `line_number`.
    #[test]
    fn test_read_since_streaming_same_line_uses_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-same-line", &entries);
        // ADR-024: no metadata header — line 0 = user. total_lines = 1.
        // Streaming line will become line 1. Frontend already saw line 1 chars 0..3.
        let map = make_streaming_map("sess-same-line", 1, "assistant", "hello world");

        // Frontend line_number=1 (caught up), offset=3 → expect "lo world".
        let result = read_messages_since(&path, 1, 3, &map, "sess-same-line", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 1);
        assert_eq!(streaming.content, "lo world");
        assert_eq!(streaming.char_offset, "hello world".chars().count());
    }

    /// ADR-022 regression: when a role transition flushed the previous
    /// streaming line to JSONL and started a NEW streaming line at a higher
    /// line_number, the frontend's stale `line_char_offset` (from the old
    /// line) must NOT be applied to the new line — otherwise the opening
    /// characters of the new line are silently dropped.
    #[test]
    fn test_read_since_streaming_new_line_ignores_stale_offset() {
        let dir = TempDir::new().unwrap();
        // ADR-024: line 0 = user, line 1 = assistant. Frontend last saw up to line 1.
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous assistant text"),
        ];
        let path = write_test_jsonl(&dir, "sess-new-line", &entries);
        // New streaming line is a thought that will become line 2.
        let map = make_streaming_map("sess-new-line", 2, "thought", "reasoning...");

        // Frontend sends line_number=1 (has NOT yet seen line 2) with a stale
        // offset of 10 that belonged to the old assistant line. The new thought
        // line must be returned in full, not skipped by 10 chars.
        let result = read_messages_since(&path, 1, 10, &map, "sess-new-line", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 2);
        assert_eq!(
            streaming.content, "reasoning...",
            "stale offset from a flushed line must not truncate the new streaming line"
        );
        assert_eq!(streaming.char_offset, "reasoning...".chars().count());
    }

    /// ADR-022 regression: when the frontend's `line_number` matches the
    /// streaming line's `line_number` but `line_char_offset` exceeds the
    /// current content length (stale offset from a previous, longer streaming
    /// line that was flushed), the offset must be reset to 0 — not clamped
    /// to `current_len` (which would return an empty delta and lose content).
    #[test]
    fn test_read_since_streaming_stale_offset_exceeds_content() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous long assistant text"),
        ];
        let path = write_test_jsonl(&dir, "sess-stale-exceeds", &entries);
        // ADR-024: line 0 = user, line 1 = assistant. Streaming line = 2.
        let map = make_streaming_map("sess-stale-exceeds", 2, "assistant", "Hello");

        // Frontend sends line_number=2 (matches streaming line) with a stale
        // offset of 100 that belonged to the previous (longer) assistant line.
        let result = read_messages_since(&path, 2, 100, &map, "sess-stale-exceeds", 0).unwrap();
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 2);
        assert_eq!(
            streaming.content, "Hello",
            "stale offset exceeding current content length must return full content"
        );
        assert_eq!(streaming.char_offset, "Hello".chars().count());
    }

    // ── read_messages_since_cursor tests (ADR-025) ──────────────────

    #[test]
    fn test_cursor_basic_no_streaming() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hello"),
            make_entry("2", "assistant", "world"),
            make_entry("3", "user", "again"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-basic", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Cursor at 0, limit 50 → all 3 messages, has_more=false
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-basic",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 3);
        assert_eq!(result.new_cursor.char_offset, 0);
        assert!(result.streaming.is_none());
    }

    #[test]
    fn test_cursor_batch_limit() {
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-batch", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Cursor at 0, limit 3 → first 3 messages, has_more=true
        let r1 = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            3,
            &map,
            "sess-cursor-batch",
            0,
        )
        .unwrap();
        assert_eq!(r1.messages.len(), 3);
        assert!(r1.has_more);
        assert_eq!(r1.new_cursor.line_number, 3);
        assert_eq!(r1.messages[0].content, "msg0");
        assert_eq!(r1.messages[2].content, "msg2");

        // Cursor at 3, limit 3 → next 3 messages, has_more=true
        let r2 = read_messages_since_cursor(&path, r1.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r2.messages.len(), 3);
        assert!(r2.has_more);
        assert_eq!(r2.new_cursor.line_number, 6);
        assert_eq!(r2.messages[0].content, "msg3");

        // Cursor at 6, limit 3 → next 3, has_more=true
        let r3 = read_messages_since_cursor(&path, r2.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r3.messages.len(), 3);
        assert!(r3.has_more);
        assert_eq!(r3.new_cursor.line_number, 9);

        // Cursor at 9, limit 3 → last 1 message, has_more=false
        let r4 = read_messages_since_cursor(&path, r3.new_cursor, 3, &map, "sess-cursor-batch", 0)
            .unwrap();
        assert_eq!(r4.messages.len(), 1);
        assert!(!r4.has_more);
        assert_eq!(r4.new_cursor.line_number, 10);
        assert_eq!(r4.messages[0].content, "msg9");
    }

    #[test]
    fn test_cursor_streaming_same_line_uses_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-same", &entries);
        // total_lines=1, streaming line at 1 with "hello world"
        let map = make_streaming_map("sess-cursor-same", 1, "assistant", "hello world");

        // Cursor at line 1 (caught up), char_offset 3 → delta "lo world"
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 3,
            },
            50,
            &map,
            "sess-cursor-same",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0); // no new complete lines
        assert!(!result.has_more);
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.line, 1);
        assert_eq!(streaming.content, "lo world");
        assert_eq!(streaming.char_offset, "hello world".chars().count());
        // Cursor advances char_offset to full length
        assert_eq!(result.new_cursor.line_number, 1);
        assert_eq!(result.new_cursor.char_offset, "hello world".chars().count());
    }

    #[test]
    fn test_cursor_streaming_new_line_resets_offset() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous text"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-newline", &entries);
        // Streaming line at 2 (new), content "reasoning..."
        let map = make_streaming_map("sess-cursor-newline", 2, "thought", "reasoning...");

        // Cursor at line 1 (behind streaming line 2), stale char_offset 10
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 10,
            },
            50,
            &map,
            "sess-cursor-newline",
            0,
        )
        .unwrap();
        // Should return line 1 (the complete assistant message)
        assert_eq!(result.messages.len(), 1);
        assert_eq!(result.messages[0].content, "previous text");
        // Streaming delta should be full "reasoning..." (stale offset reset)
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.content, "reasoning...");
        // Cursor advances to line 2, char_offset = full streaming content length
        assert_eq!(result.new_cursor.line_number, 2);
        assert_eq!(
            result.new_cursor.char_offset,
            "reasoning...".chars().count()
        );
    }

    #[test]
    fn test_cursor_streaming_stale_offset_exceeds_content() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hi"),
            make_entry("2", "assistant", "previous long text"),
        ];
        let path = write_test_jsonl(&dir, "sess-cursor-stale", &entries);
        // Streaming line at 2, short content "Hello"
        let map = make_streaming_map("sess-cursor-stale", 2, "assistant", "Hello");

        // Cursor at line 2 (matches streaming line), stale char_offset 100
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 2,
                char_offset: 100,
            },
            50,
            &map,
            "sess-cursor-stale",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0); // no new complete lines
        let streaming = result.streaming.expect("streaming line expected");
        assert_eq!(streaming.content, "Hello");
        assert_eq!(streaming.char_offset, "Hello".chars().count());
    }

    #[test]
    fn test_cursor_batch_with_streaming_delta() {
        // Background session scenario: 100 complete lines pending + streaming.
        // Streaming delta is NOT returned during batch catch-up (cursor behind
        // streaming line). It's only returned in the final batch when the
        // cursor catches up to the streaming line.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..100)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-bg", &entries);
        // Streaming line at 100, content "streaming content"
        let map = make_streaming_map("sess-cursor-bg", 100, "assistant", "streaming content");

        // Cursor at 0 (way behind), limit 50 — batch 1
        let r1 = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-bg",
            0,
        )
        .unwrap();
        assert_eq!(r1.messages.len(), 50);
        assert!(r1.has_more);
        assert_eq!(r1.new_cursor.line_number, 50);
        // Streaming delta NOT returned (cursor at 50 < streaming at 100)
        assert!(
            r1.streaming.is_none(),
            "no streaming delta during batch catch-up"
        );
        assert_eq!(r1.new_cursor.char_offset, 0);

        // Batch 2: cursor at 50, limit 50 — catches up to line 100
        let r2 = read_messages_since_cursor(&path, r1.new_cursor, 50, &map, "sess-cursor-bg", 0)
            .unwrap();
        assert_eq!(r2.messages.len(), 50);
        assert!(!r2.has_more);
        assert_eq!(r2.new_cursor.line_number, 100);
        // Streaming delta IS returned now (cursor at 100 == streaming at 100)
        let s2 = r2
            .streaming
            .as_ref()
            .expect("streaming should be returned when caught up");
        assert_eq!(
            s2.content, "streaming content",
            "full content on first caught-up poll"
        );
        assert_eq!(s2.char_offset, "streaming content".chars().count());
        assert_eq!(
            r2.new_cursor.char_offset,
            "streaming content".chars().count()
        );

        // Batch 3: cursor at 100, no new complete lines, streaming delta only
        let r3 = read_messages_since_cursor(&path, r2.new_cursor, 50, &map, "sess-cursor-bg", 0)
            .unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        let s3 = r3
            .streaming
            .as_ref()
            .expect("streaming delta on caught-up poll");
        assert_eq!(s3.content, "", "no new streaming chars");
    }

    #[test]
    fn test_cursor_at_total_lines_no_messages() {
        // Cursor already caught up, no streaming → empty result
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-caughtup", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 1,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-caughtup",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 1);
        assert!(result.streaming.is_none());
    }

    #[test]
    fn test_cursor_clamped_to_total_lines() {
        // Cursor exceeds total_lines (defensive: JSONL was truncated)
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-clamp", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 999,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-clamp",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        // Cursor is clamped to total_lines (1)
        assert_eq!(result.new_cursor.line_number, 1);
    }

    #[test]
    fn test_cursor_uses_cached_total_lines() {
        // When cached_total_lines > 0, it takes precedence over file scan.
        // In production, committed_lines is always accurate (ADR-022: incremented
        // AFTER write).  This test verifies the precedence logic only.
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..3)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "sess-cursor-cached", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // File has 3 lines, cache says 3 — should return all 3.
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-cached",
            3,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert!(!result.has_more);
        assert_eq!(result.new_cursor.line_number, 3);
        assert_eq!(result.total_lines, 3);

        // File has 3 lines, cache says 0 — should fall back to file scan.
        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "sess-cursor-cached",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 3);
        assert_eq!(result.total_lines, 3);
    }

    #[test]
    fn test_cursor_empty_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("conversations").join("empty.jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            50,
            &map,
            "empty",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(!result.has_more);
        assert_eq!(result.total_lines, 0);
        assert_eq!(result.new_cursor.line_number, 0);
    }

    #[test]
    fn test_cursor_limit_zero() {
        // Edge case: limit=0 → no messages, but has_more may still be true
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "sess-cursor-lim0", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        let result = read_messages_since_cursor(
            &path,
            DeliveryCursor {
                line_number: 0,
                char_offset: 0,
            },
            0,
            &map,
            "sess-cursor-lim0",
            0,
        )
        .unwrap();
        assert_eq!(result.messages.len(), 0);
        assert!(result.has_more); // 0 < 1
        assert_eq!(result.new_cursor.line_number, 0);
    }

    // ── End-to-end delivery flow tests (ADR-025) ─────────────────────
    //
    // These tests simulate the full delivery flow that SessionManager +
    // cli.rs perform: full load (reset cursor) → incremental poll →
    // batch catch-up → streaming flush → final poll.  They exercise
    // read_messages_since_cursor with realistic cursor management,
    // covering all branches and edge cases.

    /// Helper: append entries to an existing JSONL file (simulates writer
    /// thread flushing new lines while session is in background).
    fn append_test_jsonl(path: &Path, entries: &[ConversationEntry]) {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        for e in entries {
            serde_json::to_writer(&mut file, e).unwrap();
            writeln!(file).unwrap();
        }
    }

    /// E2E: Full lifecycle — full load resets cursor, then incremental
    /// polls deliver new data.
    #[test]
    fn e2e_full_load_then_incremental() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "hello"),
            make_entry("2", "assistant", "world"),
        ];
        let path = write_test_jsonl(&dir, "e2e-lifecycle", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-lifecycle";

        // Step 1: Full load — read all messages via pagination.
        // SessionManager.reset_delivery_cursor(sid, total_lines=2)
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Step 2: Incremental poll — no new data, cursor already at end.
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 2);

        // Step 3: Writer appends a new line (simulates flush).
        append_test_jsonl(&path, &[make_entry("3", "user", "new message")]);

        // Step 4: Incremental poll — should return the new line.
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.messages[0].content, "new message");
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 3);
    }

    /// E2E: Background session — 100 lines accumulate while "away",
    /// then batch catch-up delivers them in batches.
    #[test]
    fn e2e_background_session_batch_catchup() {
        let dir = TempDir::new().unwrap();
        // Initial 2 lines (already delivered via full load)
        let entries = vec![
            make_entry("1", "user", "initial"),
            make_entry("2", "assistant", "response"),
        ];
        let path = write_test_jsonl(&dir, "e2e-bg", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-bg";

        // Full load done — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Session goes to background. Writer appends 100 more lines.
        let new_entries: Vec<ConversationEntry> = (0..100)
            .map(|i| make_entry(&format!("bg{}", i), "user", &format!("bg-msg{}", i)))
            .collect();
        append_test_jsonl(&path, &new_entries);

        // User returns — incremental poll with limit=50
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 50);
        assert!(r1.has_more);
        assert_eq!(r1.messages[0].content, "bg-msg0");
        assert_eq!(r1.messages[49].content, "bg-msg49");
        cursor = r1.new_cursor;
        assert_eq!(cursor.line_number, 52);

        // Immediate re-poll (batch catch-up)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 50);
        assert!(!r2.has_more); // 102 == 102, all complete lines delivered
        assert_eq!(r2.messages[0].content, "bg-msg50");
        assert_eq!(r2.messages[49].content, "bg-msg99");
        cursor = r2.new_cursor;
        assert_eq!(cursor.line_number, 102);

        // Final poll — no more complete lines
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        assert_eq!(r3.new_cursor.line_number, 102);
    }

    /// E2E: Streaming line lifecycle — delta delivery, flush, new line.
    #[test]
    fn e2e_streaming_flush_lifecycle() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "hi")];
        let path = write_test_jsonl(&dir, "e2e-stream", &entries);
        let sid = "e2e-stream";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };

        // Streaming line starts at line 1, content "Hello"
        {
            let mut m = map.write().unwrap();
            m.insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 1,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "Hello".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming delta "Hello" (full content, cursor caught up)
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 0); // no new complete lines
        let s1 = r1.streaming.as_ref().expect("streaming delta");
        assert_eq!(s1.content, "Hello");
        assert_eq!(s1.char_offset, 5);
        cursor = r1.new_cursor;
        assert_eq!(cursor.line_number, 1);
        assert_eq!(cursor.char_offset, 5);

        // More content arrives: " world" appended
        {
            let mut m = map.write().unwrap();
            m.get_mut(sid).unwrap().accumulated_content = "Hello world".to_string();
        }

        // Poll 2: streaming delta " world" (incremental)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 0);
        let s2 = r2.streaming.as_ref().expect("streaming delta");
        assert_eq!(s2.content, " world");
        assert_eq!(s2.char_offset, 11);
        cursor = r2.new_cursor;
        assert_eq!(cursor.char_offset, 11);

        // Flush: write "Hello world" to JSONL, remove streaming line
        append_test_jsonl(&path, &[make_entry("2", "assistant", "Hello world")]);
        map.write().unwrap().remove(sid);

        // New streaming line starts at line 2, content "Next"
        {
            let mut m = map.write().unwrap();
            m.insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 2,
                    role: "thought".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "Next".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 3: flushed line + new streaming delta
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 1);
        assert_eq!(r3.messages[0].content, "Hello world");
        let s3 = r3.streaming.as_ref().expect("new streaming delta");
        assert_eq!(s3.content, "Next", "full content of new streaming line");
        assert_eq!(s3.line, 2);
        cursor = r3.new_cursor;
        assert_eq!(cursor.line_number, 2); // advanced past flushed line
        assert_eq!(cursor.char_offset, 4); // "Next" = 4 chars
    }

    /// E2E: Full load resets cursor — incremental poll after full load
    /// returns nothing (all existing lines already delivered).
    #[test]
    fn e2e_full_load_resets_cursor() {
        let dir = TempDir::new().unwrap();
        let entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("m{}", i), "user", &format!("msg{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "e2e-reset", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-reset";

        // Simulate: cursor was at 3 (some incremental polls happened)
        let cursor_before = DeliveryCursor {
            line_number: 3,
            char_offset: 0,
        };

        // Full load happens — reset_delivery_cursor(sid, total_lines=10)
        let cursor = DeliveryCursor {
            line_number: 10,
            char_offset: 0,
        };

        // Incremental poll — should return nothing (cursor at end)
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);

        // Verify the reset actually happened (cursor was 3, now 10)
        assert_ne!(cursor_before.line_number, cursor.line_number);
        assert_eq!(cursor.line_number, 10);
    }

    /// E2E: Batch catch-up with streaming — streaming delta is NOT
    /// returned during catch-up, only when cursor catches up.
    #[test]
    fn e2e_batch_catchup_with_streaming() {
        let dir = TempDir::new().unwrap();
        // 5 initial lines (delivered via full load)
        let entries: Vec<ConversationEntry> = (0..5)
            .map(|i| make_entry(&format!("i{}", i), "user", &format!("init{}", i)))
            .collect();
        let path = write_test_jsonl(&dir, "e2e-batch-stream", &entries);
        let sid = "e2e-batch-stream";

        // 10 more lines accumulate while "away"
        let new_entries: Vec<ConversationEntry> = (0..10)
            .map(|i| make_entry(&format!("n{}", i), "user", &format!("new{}", i)))
            .collect();
        append_test_jsonl(&path, &new_entries);

        // Streaming line at 15 (after all complete lines)
        let map = make_streaming_map(sid, 15, "assistant", "streaming content");

        // Cursor at 5 (after initial full load), limit=3
        let mut cursor = DeliveryCursor {
            line_number: 5,
            char_offset: 0,
        };

        // Batch 1: lines 5-7, has_more=true, NO streaming delta
        let r1 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r1.messages.len(), 3);
        assert!(r1.has_more);
        assert!(r1.streaming.is_none(), "no streaming during batch catch-up");
        cursor = r1.new_cursor;

        // Batch 2: lines 8-10, has_more=true, NO streaming delta
        let r2 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 3);
        assert!(r2.has_more);
        assert!(r2.streaming.is_none());
        cursor = r2.new_cursor;

        // Batch 3: lines 11-13, has_more=true, NO streaming delta
        let r3 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 3);
        assert!(r3.has_more);
        assert!(r3.streaming.is_none());
        cursor = r3.new_cursor;

        // Batch 4: lines 14, has_more=false (14 < 15), cursor at 14 < 15
        // Wait: 5 initial + 10 new = 15 total. cursor was 5, batches: 5→8→11→14→15
        // Batch 4: lines 14, has_more = 14 < 15 = true? No, 14+3=15=min(15,17)=15
        // So batch 4: lines[14..15) = 1 line, cursor→15, has_more=15<15=false
        let r4 = read_messages_since_cursor(&path, cursor, 3, &map, sid, 0).unwrap();
        assert_eq!(r4.messages.len(), 1);
        assert!(!r4.has_more);
        // Cursor at 15 == streaming.line_number(15) → streaming delta returned!
        let s4 = r4
            .streaming
            .as_ref()
            .expect("streaming delta when caught up");
        assert_eq!(s4.content, "streaming content");
        assert_eq!(s4.line, 15);
        cursor = r4.new_cursor;
        assert_eq!(cursor.line_number, 15);
        assert_eq!(cursor.char_offset, "streaming content".chars().count());
    }

    /// E2E: Multiple incremental polls with growing streaming content.
    /// Verifies char_offset advances correctly across polls.
    #[test]
    fn e2e_multiple_polls_streaming_growth() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("1", "user", "start")];
        let path = write_test_jsonl(&dir, "e2e-growth", &entries);
        let sid = "e2e-growth";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };

        // Streaming line at 1, initially empty
        {
            map.write().unwrap().insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 1,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: String::new(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming exists but empty → delta is "", char_offset=0
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s1 = r1.streaming.as_ref().expect("streaming");
        assert_eq!(s1.content, "");
        assert_eq!(s1.char_offset, 0);
        cursor = r1.new_cursor;
        assert_eq!(cursor.char_offset, 0);

        // Content grows to "abc"
        map.write()
            .unwrap()
            .get_mut(sid)
            .unwrap()
            .accumulated_content = "abc".to_string();

        // Poll 2: delta = "abc" (from offset 0)
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s2 = r2.streaming.as_ref().expect("streaming");
        assert_eq!(s2.content, "abc");
        assert_eq!(s2.char_offset, 3);
        cursor = r2.new_cursor;
        assert_eq!(cursor.char_offset, 3);

        // Content grows to "abcdef"
        map.write()
            .unwrap()
            .get_mut(sid)
            .unwrap()
            .accumulated_content = "abcdef".to_string();

        // Poll 3: delta = "def" (from offset 3)
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s3 = r3.streaming.as_ref().expect("streaming");
        assert_eq!(s3.content, "def");
        assert_eq!(s3.char_offset, 6);
        cursor = r3.new_cursor;
        assert_eq!(cursor.char_offset, 6);
    }

    /// E2E: done event final poll — after all streaming is flushed,
    /// the final poll delivers the last flushed line.
    #[test]
    fn e2e_done_event_final_poll() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "question"),
            make_entry("2", "assistant", "partial"),
        ];
        let path = write_test_jsonl(&dir, "e2e-done", &entries);
        let sid = "e2e-done";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Streaming line at 2, content "final answer"
        {
            map.write().unwrap().insert(
                sid.to_string(),
                StreamingLine {
                    line_number: 2,
                    role: "assistant".to_string(),
                    message_id: uuid::Uuid::new_v4().to_string(),
                    accumulated_content: "final answer".to_string(),
                    started_at: chrono::Utc::now().to_rfc3339(),
                    started_at_ms: 0,
                    interleaved: None,
                },
            );
        }

        // Poll 1: streaming delta "final answer"
        let r1 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        let s1 = r1.streaming.as_ref().expect("streaming");
        assert_eq!(s1.content, "final answer");
        cursor = r1.new_cursor;

        // done event: flush streaming, remove from map
        append_test_jsonl(&path, &[make_entry("3", "assistant", "final answer")]);
        map.write().unwrap().remove(sid);

        // Final poll (done handler): should deliver the flushed line
        let r2 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r2.messages.len(), 1);
        assert_eq!(r2.messages[0].content, "final answer");
        assert!(!r2.has_more);
        assert!(r2.streaming.is_none(), "no streaming after flush");
        cursor = r2.new_cursor;
        assert_eq!(cursor.line_number, 3);

        // Another poll — nothing left
        let r3 = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r3.messages.len(), 0);
        assert!(!r3.has_more);
        assert!(r3.streaming.is_none());
    }

    /// E2E: compacting_ended one-shot poll — compaction record written
    /// to JSONL, one-shot incremental poll delivers it.
    #[test]
    fn e2e_compacting_ended_oneshot_poll() {
        let dir = TempDir::new().unwrap();
        let entries = vec![
            make_entry("1", "user", "msg1"),
            make_entry("2", "assistant", "reply1"),
        ];
        let path = write_test_jsonl(&dir, "e2e-compact", &entries);
        let sid = "e2e-compact";
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));

        // Full load — cursor at 2
        let mut cursor = DeliveryCursor {
            line_number: 2,
            char_offset: 0,
        };

        // Compaction happens: compaction record written to JSONL
        append_test_jsonl(
            &path,
            &[make_compaction_entry("3", "<summary>compacted</summary>")],
        );

        // compacting_ended: one-shot incremental poll
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 1);
        assert_eq!(r.messages[0].kind.as_deref(), Some(ENTRY_KIND_COMPACTION));
        assert!(!r.has_more);
        cursor = r.new_cursor;
        assert_eq!(cursor.line_number, 3);
    }

    /// E2E: Cursor survives multiple write-then-poll cycles.
    /// Verifies cursor advancement is cumulative and correct.
    #[test]
    fn e2e_cumulative_cursor_advancement() {
        let dir = TempDir::new().unwrap();
        let entries = vec![make_entry("0", "user", "base")];
        let path = write_test_jsonl(&dir, "e2e-cumulative", &entries);
        let map: StreamingStateMap = Arc::new(RwLock::new(HashMap::new()));
        let sid = "e2e-cumulative";

        // Full load — cursor at 1
        let mut cursor = DeliveryCursor {
            line_number: 1,
            char_offset: 0,
        };
        let mut total_delivered = 0;

        // 5 rounds of: write 3 lines → poll → verify
        for round in 0..5 {
            let round_entries: Vec<ConversationEntry> = (0..3)
                .map(|i| {
                    make_entry(
                        &format!("r{}c{}", round, i),
                        "user",
                        &format!("round{}-msg{}", round, i),
                    )
                })
                .collect();
            append_test_jsonl(&path, &round_entries);

            let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
            assert_eq!(
                r.messages.len(),
                3,
                "round {} should deliver 3 messages",
                round
            );
            assert!(!r.has_more);
            total_delivered += r.messages.len();
            cursor = r.new_cursor;
        }

        assert_eq!(total_delivered, 15);
        // 1 initial + 15 new = 16 total lines
        assert_eq!(cursor.line_number, 16);

        // Final poll — nothing left
        let r = read_messages_since_cursor(&path, cursor, 50, &map, sid, 0).unwrap();
        assert_eq!(r.messages.len(), 0);
        assert!(!r.has_more);
    }

    // ── ADR-047 tests ──────────────────────────────────────────────────

    /// Helper: create a ConversationSession for testing.
    fn make_test_session() -> ConversationSession {
        let temp_dir = TempDir::new().unwrap();
        let work_dir = temp_dir.path();
        let session_id = generate_session_id();
        let (session, _config_rx, _state_rx) = ConversationSession::new(
            work_dir,
            &session_id,
            SessionConfig {
                agent_id: "com.test.agent".to_string(),
                workspace_id: None,
                model: None,
                provider: None,
            },
            0,
            Arc::new(AtomicUsize::new(0)),
        )
        .unwrap();
        // Leak the temp_dir so it stays alive for the session's lifetime.
        std::mem::forget(temp_dir);
        session
    }

    /// ADR-047 acceptance #2: apply_config writes to the meta store immediately.
    #[test]
    fn test_apply_config_persists_model_to_meta() {
        let session = make_test_session();

        let delta = crate::agent::session_config::SessionConfigDelta {
            model: Some("gpt-4o".to_string()),
            provider: Some("openai".to_string()),
            ..Default::default()
        };
        session.apply_config(&delta);

        // Verify in-memory state
        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.model.as_deref(), Some("gpt-4o"));
        assert_eq!(snapshot.provider.as_deref(), Some("openai"));

        // Verify the persisted meta row reflects the new values.
        let meta = read_session_meta(&session.conversations_dir, &session.session_id).unwrap();
        assert_eq!(meta.model.as_deref(), Some("gpt-4o"));
        assert_eq!(meta.provider.as_deref(), Some("openai"));
    }

    /// ADR-047 acceptance #2: apply_config writes temperature to the meta store.
    #[test]
    fn test_apply_config_persists_temperature_to_meta() {
        let session = make_test_session();

        let delta = crate::agent::session_config::SessionConfigDelta {
            temperature: Some(0.7),
            ..Default::default()
        };
        session.apply_config(&delta);

        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.temperature, Some(0.7));

        let meta = read_session_meta(&session.conversations_dir, &session.session_id).unwrap();
        assert_eq!(meta.temperature, Some(0.7));
    }

    /// ADR-047 acceptance #4: config_version increments after apply_config.
    #[test]
    fn test_config_version_increments() {
        let session = make_test_session();
        let v0 = session.config_version();
        assert_eq!(v0, 0);

        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            model: Some("test-model".to_string()),
            ..Default::default()
        });
        let v1 = session.config_version();
        assert_eq!(v1, 1);

        // Empty delta (all None) should NOT increment version
        session.apply_config(&crate::agent::session_config::SessionConfigDelta::default());
        let v2 = session.config_version();
        assert_eq!(v2, 1, "empty delta must not increment config_version");

        // Another change increments again
        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            temperature: Some(0.5),
            ..Default::default()
        });
        let v3 = session.config_version();
        assert_eq!(v3, 2);
    }

    /// ADR-047 acceptance #3: apply_config triggers config_change_tx.
    #[test]
    fn test_apply_config_notifies_config_change() {
        let (session, mut config_rx) = {
            let temp_dir = TempDir::new().unwrap();
            let work_dir = temp_dir.path();
            let session_id = generate_session_id();
            let (s, config_rx, _state_rx) = ConversationSession::new(
                work_dir,
                &session_id,
                SessionConfig {
                    agent_id: "com.test.agent".to_string(),
                    workspace_id: None,
                    model: None,
                    provider: None,
                },
                0,
                Arc::new(AtomicUsize::new(0)),
            )
            .unwrap();
            std::mem::forget(temp_dir);
            (s, config_rx)
        };

        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            model: Some("notify-test".to_string()),
            ..Default::default()
        });

        let rt = tokio::runtime::Runtime::new().unwrap();
        let change = rt.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(1), config_rx.recv()).await
        });
        assert!(
            change.is_ok(),
            "config_change_tx should have sent a notification"
        );
        let change = change.unwrap().unwrap();
        assert_eq!(change.snapshot.model_id, "notify-test");
    }

    /// ADR-047 acceptance #1: config_snapshot returns current state after multiple apply_config calls.
    #[test]
    fn test_config_snapshot_reflects_all_fields() {
        let session = make_test_session();

        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            model: Some("claude-3".to_string()),
            ..Default::default()
        });
        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            workspace_id: Some("ws-123".to_string()),
            ..Default::default()
        });
        session.apply_config(&crate::agent::session_config::SessionConfigDelta {
            reasoning_effort: Some("high".to_string()),
            temperature: Some(0.3),
            title: Some("Test Title".to_string()),
            ..Default::default()
        });

        let snapshot = session.config_snapshot();
        assert_eq!(snapshot.model.as_deref(), Some("claude-3"));
        assert_eq!(snapshot.workspace_id.as_deref(), Some("ws-123"));
        assert_eq!(snapshot.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(snapshot.temperature, Some(0.3));
        assert_eq!(snapshot.title.as_deref(), Some("Test Title"));
    }

    /// ADR-047 acceptance #5: SessionConfigDelta supports partial construction.
    #[test]
    fn test_session_config_delta_partial_construction() {
        let d1 = crate::agent::session_config::SessionConfigDelta {
            model: Some("m1".to_string()),
            ..Default::default()
        };
        assert!(d1.model.is_some());
        assert!(d1.provider.is_none());
        assert!(d1.temperature.is_none());

        let d2 = crate::agent::session_config::SessionConfigDelta {
            temperature: Some(0.8),
            ..Default::default()
        };
        assert!(d2.model.is_none());
        assert!(d2.temperature.is_some());

        let d3 = crate::agent::session_config::SessionConfigDelta::default();
        assert!(d3.model.is_none());
    }

    /// ADR-076 §决策 4: the `x-user-id` header is the whole identity
    /// contract with the Gateway. Absent must mean *unfiltered* (local
    /// mode), never "anonymous, deny everything" — the Gateway simply
    /// does not inject the header when the account system is off.
    #[test]
    fn session_scope_from_header_value() {
        let cases = [
            (None, SessionScope::Unfiltered),
            (Some(""), SessionScope::Unfiltered), // empty == absent
            (Some("*"), SessionScope::Unfiltered), // administrator
            (Some("u-alice"), SessionScope::user("u-alice")),
        ];
        for (input, expected) in cases {
            assert_eq!(
                SessionScope::from_header_value(input),
                expected,
                "input = {input:?}"
            );
        }
        // The unfiltered scope has no user id, so `create` records no owner.
        assert_eq!(SessionScope::Unfiltered.caller_uid(), None);
        assert_eq!(SessionScope::user("u-1").caller_uid(), Some("u-1"));
    }

    /// The read/write rules are the whole point of the visibility switch:
    /// public = visible to all, private = owner only, and **visible is not
    /// the same as writable**.
    #[test]
    fn visibility_and_ownership_gate_read_and_write() {
        let alice = SessionScope::user("u-alice");
        let bob = SessionScope::user("u-bob");
        // `Unfiltered` is local mode: no accounts, so no second identity to
        // protect a session from. The administrator case is the separate
        // test below — it reads everything but writes only its own.
        let local = SessionScope::Unfiltered;

        let meta = |owner: Option<&str>, visibility: Option<SessionVisibility>| SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: "s".into(),
            agent_id: "a".into(),
            created_at: "t".into(),
            initiator: owner.map(str::to_string),
            visibility,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: "t".into(),
            tokens: None,
            corrupted: false,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
        chat_session_id: None,
            model_usage: None,
            title_source: None,
        };

        // (owner, visibility) -> (alice reads, bob reads, alice writes, bob writes)
        let cases = [
            // Unset visibility defaults to public.
            (Some("u-alice"), None, true, true, true, false),
            // Explicit public behaves identically.
            (
                Some("u-alice"),
                Some(SessionVisibility::Public),
                true,
                true,
                true,
                false,
            ),
            // Private is owner-only, for read AND write.
            (Some("u-alice"), Some(SessionVisibility::Private), true, false, true, false),
            // Legacy / local-mode sessions have no owner: readable by all
            // and still writable by all, so nobody is locked out of their
            // own pre-account history.
            (None, None, true, true, true, true),
            (None, Some(SessionVisibility::Public), true, true, true, true),
            // ...but an ownerless session marked private is *unclaimed*:
            // nobody but an administrator gets it, in either direction.
            // This is the agent's cold-start session — see
            // `is_readable_by`. Collapsing it into the row above is how
            // two accounts end up sharing one conversation.
            (None, Some(SessionVisibility::Private), false, false, false, false),
        ];

        for (owner, visibility, r_alice, r_bob, w_alice, w_bob) in cases {
            let m = meta(owner, visibility);
            let label = format!("owner={owner:?} visibility={visibility:?}");
            assert_eq!(m.is_readable_by(&alice), r_alice, "alice read: {label}");
            assert_eq!(m.is_readable_by(&bob), r_bob, "bob read: {label}");
            assert_eq!(m.is_writable_by(&alice), w_alice, "alice write: {label}");
            assert_eq!(m.is_writable_by(&bob), w_bob, "bob write: {label}");
            // Local mode has no accounts at all, so nothing is blocked.
            assert!(m.is_readable_by(&local), "local read: {label}");
            assert!(m.is_writable_by(&local), "local write: {label}");
        }
    }

    /// Minimal `SessionMeta` for the scope tests: everything optional is
    /// absent, so each test sets only the fields it is about.
    fn bare_session_meta() -> SessionMeta {
        SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: "s".into(),
            agent_id: "a".into(),
            created_at: "t".into(),
            initiator: None,
            visibility: None,
            chat_session_id: None,
            title: None,
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: "t".into(),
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

    /// ADR-076 §决策 4: an administrator reads everything (support
    /// inspection, `as_user`) but is **not** exempt from the single-initiator
    /// rule on writes. Letting admins write someone else's execution session
    /// would put a second person inside a conversation that is defined as
    /// having exactly one.
    #[test]
    fn admin_reads_everything_but_writes_only_its_own() {
        let admin = SessionScope::admin("u-admin");
        let alice = SessionScope::user("u-alice");

        let owned_by_alice = SessionMeta {
            aware_users: Vec::new(),
            initiator: Some("u-alice".into()),
            visibility: Some(SessionVisibility::Private),
            ..bare_session_meta()
        };
        assert!(owned_by_alice.is_readable_by(&admin), "admin reads others");
        assert!(
            !owned_by_alice.is_writable_by(&admin),
            "admin must not write another initiator's session"
        );

        let owned_by_admin = SessionMeta {
            aware_users: Vec::new(),
            initiator: Some("u-admin".into()),
            ..owned_by_alice.clone()
        };
        assert!(owned_by_admin.is_writable_by(&admin), "own session writable");
        assert!(
            !owned_by_admin.is_writable_by(&alice),
            "and the reverse holds too"
        );

        // The reverse holds for a plain account: the admin's private session
        // is neither readable nor writable for alice — `as_user` is an
        // ordinary user scope, it buys no write.
        let as_alice = SessionScope::user("u-alice");
        assert!(!owned_by_admin.is_readable_by(&as_alice));
        assert!(!owned_by_admin.is_writable_by(&as_alice));
    }

    /// The header pair is what tells the two admin-ish scopes apart.
    #[test]
    fn admin_header_scope_is_distinct_from_unfiltered() {
        let admin = SessionScope::from_headers(Some("*"), Some("u-admin"), Some("cs-1"));
        assert_eq!(
            admin,
            SessionScope::Admin {
                uid: "u-admin".into(),
                chats: vec!["cs-1".into()],
            }
        );
        assert_eq!(admin.caller_uid(), Some("u-admin"));
        // No admin header → local mode, unchanged.
        assert_eq!(
            SessionScope::from_headers(Some("*"), None, None),
            SessionScope::Unfiltered
        );
        // `as_user` arrives as a plain user, admin header absent.
        assert_eq!(
            SessionScope::from_headers(Some("u-bob"), None, None),
            SessionScope::user("u-bob")
        );
    }

    /// Design 27 §8.2: `Members` visibility resolves against the caller's
    /// Chat membership — the bound session's participants read the group
    /// execution history, everyone else gets a hidden 404, and the binding
    /// never grants write (participants' own messages enter through the
    /// agent's delivery path, not a direct session write).
    #[test]
    fn members_visibility_gates_read_on_chat_membership() {
        fn session_meta_fixture() -> SessionMeta {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: "s".into(),
                agent_id: "a".into(),
                created_at: "t".into(),
                initiator: None,
                visibility: None,
                chat_session_id: None,
                title: None,
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: "t".into(),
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
        let owner = SessionScope::user("u-alice");
        let member = SessionScope::User {
            uid: "u-bob".into(),
            chats: vec!["cs-group-1".into()],
        };
        let outsider = SessionScope::User {
            uid: "u-carol".into(),
            chats: vec!["cs-other".into()],
        };
        // §8.3: a removed participant — the binding is no longer in their
        // scope set. This is the exact shape the Gateway injects after
        // `remove_participant`, and it must read as revoked.
        let revoked = SessionScope::user("u-bob");

        let bound = || SessionMeta {
            aware_users: Vec::new(),
            chat_session_id: Some("cs-group-1".into()),
            visibility: Some(SessionVisibility::Members),
            initiator: Some("u-alice".into()),
            ..session_meta_fixture()
        };
        let m = bound();
        assert!(m.is_readable_by(&owner), "owner reads own session");
        assert!(m.is_readable_by(&member), "chat participant reads");
        assert!(!m.is_readable_by(&outsider), "non-participant hidden");
        assert!(!m.is_readable_by(&revoked), "removed participant revoked");
        assert!(m.is_readable_by(&SessionScope::Unfiltered), "admin reads");

        // Write stays owner-only: membership is a read grant (§8.2), not
        // an ownership transfer.
        assert!(m.is_writable_by(&owner));
        assert!(!m.is_writable_by(&member));
        assert!(!m.is_writable_by(&outsider));

        // Ownerless + Members (a binding without an attributable creator)
        // is readable through the chat path only.
        let unowned = SessionMeta {
            aware_users: Vec::new(),
            initiator: None,
            ..bound()
        };
        assert!(unowned.is_readable_by(&member));
        assert!(!unowned.is_readable_by(&owner));
        // §8.2 boundary unchanged: membership is a read grant, so a plain
        // account never writes an ownerless chat-bound session either.
        assert!(!unowned.is_writable_by(&member), "membership never writes");
        assert!(
            !unowned.is_writable_by(&outsider),
            "reading comes first: a non-participant cannot write"
        );
        // Regression (admin's own chat-bound session read-only after a
        // rebuild): with no initiator there is no single-initiator rule to
        // defeat, and an unclaimed chat-bound session is otherwise
        // unreachable from every surface — locked as "shared by another
        // account" for everyone, admin included. The administrator may adopt
        // it; that is what makes such a row recoverable at all.
        let admin = SessionScope::Admin {
            uid: "u-root".into(),
            chats: vec!["cs-group-1".into()],
        };
        assert!(unowned.is_writable_by(&admin), "admin may adopt an ownerless session");
        assert!(unowned.is_writable_by(&SessionScope::admin("u-root")));
        assert!(
            !SessionMeta {
                aware_users: Vec::new(),
                visibility: Some(SessionVisibility::Private),
                ..unowned.clone()
            }
            .is_writable_by(&admin),
            "ownerless `Private` stays closed even to an admin"
        );

        // `Members` without a binding is inert: nothing to match against,
        // so only owner / admin reach it.
        let unbound = SessionMeta {
            aware_users: Vec::new(),
            chat_session_id: None,
            ..bound()
        };
        assert!(unbound.is_readable_by(&owner));
        assert!(!unbound.is_readable_by(&member));
    }

    /// The listing filter must run **before** pagination. Filtering the
    /// returned page instead would hand back short pages and a page count
    /// pointing at rows the caller cannot see.
    #[tokio::test]
    async fn scan_filters_by_scope_before_paginating() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-scope-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, owner: Option<&str>, v: Option<SessionVisibility>, at: &str| {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: sid.into(),
                agent_id: "a".into(),
                created_at: at.into(),
                initiator: owner.map(str::to_string),
                visibility: v,
                title: Some(sid.into()),
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: at.into(),
                tokens: None,
                corrupted: false,
                llm_call_counter: None,
            perf: None,
                model_ratio: None,
                last_compaction_offset: None,
            chat_session_id: None,
                model_usage: None,
                title_source: None,
            }
        };

        // Newest first (last_active_at desc).
        write_session_meta(
            &conv,
            &meta("s-legacy", None, None, "2026-01-03T00:00:00Z"),
        )
        .unwrap();
        write_session_meta(
            &conv,
            &meta(
                "s-bob-private",
                Some("u-bob"),
                Some(SessionVisibility::Private),
                "2026-01-02T00:00:00Z",
            ),
        )
        .unwrap();
        write_session_meta(
            &conv,
            &meta("s-alice", Some("u-alice"), None, "2026-01-01T00:00:00Z"),
        )
        .unwrap();

        let scan = |scope: SessionScope| {
            let conv = conv.clone();
            async move {
                let (sessions, total, _) =
                    scan_sessions_async(conv, Some(1), Some(2), scope).await.unwrap();
                (
                    sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
                    total,
                )
            }
        };

        // Alice: legacy + her own. Bob's private session is gone, and
        // `total` already reflects that (2, not 3) even though the page
        // size is 2 — the filter runs before pagination.
        let (ids, total) = scan(SessionScope::user("u-alice")).await;
        assert_eq!(ids, vec!["s-legacy", "s-alice"]);
        assert_eq!(total, 2, "total must count the filtered set, not all rows");

        // Bob: everything except Alice's *private* sessions — her session
        // here is public (the default), so he can read it. Privacy is
        // per-session, not a blanket "only show me my own".
        let (ids, total) = scan(SessionScope::user("u-bob")).await;
        assert_eq!(ids, vec!["s-legacy", "s-bob-private"]);
        assert_eq!(total, 3);

        // Unfiltered (admin / local mode): everything, first page only.
        let (ids, total) = scan(SessionScope::Unfiltered).await;
        assert_eq!(ids, vec!["s-legacy", "s-bob-private"]);
        assert_eq!(total, 3, "unfiltered total counts every session");

        // Visibility travels with the row so the client can render the
        // share toggle without a second request.
        let (sessions, _, _) =
            scan_sessions_async(conv.clone(), None, None, SessionScope::Unfiltered)
                .await
                .unwrap();
        assert_eq!(sessions[1].visibility, Some(SessionVisibility::Private));
        assert_eq!(sessions[0].visibility, None);

        // `can_write` travels with the row: it is the frontend's only signal
        // for disabling the session write controls, and it is NOT derivable
        // from visibility — a public session is readable by every account
        // but writable only by its owner.
        let (sessions, _, _) = scan_sessions_async(
            conv.clone(),
            None,
            None,
            SessionScope::user("u-bob"),
        )
        .await
        .unwrap();
        let by_id = |id: &str| {
            sessions
                .iter()
                .find(|s| s.session_id == id)
                .unwrap_or_else(|| panic!("{id} missing from bob's scan"))
        };
        assert!(
            !by_id("s-alice").can_write,
            "alice's public session is readable by bob but not writable by him"
        );
        assert!(by_id("s-bob-private").can_write, "bob owns his session");
        assert!(
            by_id("s-legacy").can_write,
            "ownerless (pre-ADR-076) sessions stay writable by any signed-in account"
        );

        // Admin (Unfiltered) may write everything, including sessions it
        // does not own — this is why the frontend cannot use
        // "owner == me" as its disable condition.
        let (sessions, _, _) =
            scan_sessions_async(conv.clone(), None, None, SessionScope::Unfiltered)
                .await
                .unwrap();
        assert!(
            sessions.iter().all(|s| s.can_write),
            "admin/local may write every session: {:?}",
            sessions
                .iter()
                .map(|s| (&s.session_id, s.can_write))
                .collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-038 `active=true`: the "which sessions are resident right now"
    /// query the desktop tab strip restores from. It must filter *before*
    /// pagination (same reason as the scope filter) and must intersect with
    /// the read filter rather than replace it.
    #[tokio::test]
    async fn active_filter_runs_before_pagination_and_stays_scope_scoped() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-active-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, owner: &str, at: &str, visibility: Option<SessionVisibility>| {
            SessionMeta {
                interveners: Vec::new(),
                aware_users: Vec::new(),
                version: 1,
                session_id: sid.into(),
                agent_id: "a".into(),
                created_at: at.into(),
                initiator: Some(owner.into()),
                visibility,
                title: Some(sid.into()),
                workspace_id: None,
                model: None,
                provider: None,
                account_id: None,
                reasoning_effort: None,
                temperature: None,
                context_window: None,
                todos: None,
                tool_policy: None,
                message_count: 0,
                last_active_at: at.into(),
                tokens: None,
                corrupted: false,
                llm_call_counter: None,
                perf: None,
                model_ratio: None,
                last_compaction_offset: None,
                chat_session_id: None,
                model_usage: None,
                title_source: None,
            }
        };

        // Five sessions, newest first by last_active_at. All readable by
        // alice except s-2, which bob keeps private.
        for i in 0..5u32 {
            let sid = format!("s-{i}");
            let (owner, visibility) = if sid == "s-2" {
                ("u-bob", Some(SessionVisibility::Private))
            } else {
                ("u-alice", None)
            };
            write_session_meta(&conv, &meta(&sid, owner, &format!("2026-01-0{}T00:00:00Z", i + 1), visibility))
                .unwrap();
        }

        // Three are resident (s-4, s-2, s-0) — one of them not readable.
        let active: std::collections::HashSet<String> =
            ["s-4", "s-2", "s-0"].iter().map(|s| s.to_string()).collect();

        let scan = |page: u32, size: u32| {
            let conv = conv.clone();
            let active = active.clone();
            async move {
                let (sessions, total, _) = scan_sessions_async_filtered(
                    conv,
                    Some(page),
                    Some(size),
                    SessionScope::user("u-alice"),
                    Some(active),
                    None,
                )
                .await
                .unwrap();
                (
                    sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
                    total,
                )
            }
        };

        // Resident ∩ readable = {s-4, s-0}. `total` counts that intersection
        // — not the 5 rows on disk, not the 3 resident ones — so a client
        // never pages into rows it cannot see.
        let (ids, total) = scan(1, 10).await;
        assert_eq!(ids, vec!["s-4", "s-0"]);
        assert_eq!(total, 2);

        // Page size honoured over the filtered set; the second page is still
        // correct (total + size is what the client pages on).
        let (ids, total) = scan(1, 1).await;
        assert_eq!(ids, vec!["s-4"]);
        assert_eq!(total, 2);
        let (ids, total) = scan(2, 1).await;
        assert_eq!(ids, vec!["s-0"]);
        assert_eq!(total, 2);

        // An empty resident set is a real answer ("nothing is open"), not a
        // request to fall back to the full list.
        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            None,
            None,
            SessionScope::Unfiltered,
            Some(std::collections::HashSet::new()),
            None,
        )
        .await
        .unwrap();
        assert!(sessions.is_empty());
        assert_eq!(total, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ADR-106 D7: a caller-supplied row rule (the Chat-scoped read rule the
    /// session listing passes for `?chat_session_id=`) must also run *before*
    /// pagination. A page and a page count computed over unfiltered rows would
    /// tell the caller how many sessions this chat is not allowed to see.
    #[tokio::test]
    async fn meta_filter_runs_before_pagination() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-scan-chat-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let conv = dir.join("conversations");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&conv).unwrap();

        let meta = |sid: &str, chat: Option<&str>, at: &str| SessionMeta {
            interveners: Vec::new(),
            aware_users: Vec::new(),
            version: 1,
            session_id: sid.into(),
            agent_id: "a".into(),
            created_at: at.into(),
            initiator: Some("u-alice".into()),
            visibility: None,
            title: Some(sid.into()),
            workspace_id: None,
            model: None,
            provider: None,
            account_id: None,
            reasoning_effort: None,
            temperature: None,
            context_window: None,
            todos: None,
            tool_policy: None,
            message_count: 0,
            last_active_at: at.into(),
            tokens: None,
            corrupted: false,
            llm_call_counter: None,
            perf: None,
            model_ratio: None,
            last_compaction_offset: None,
            chat_session_id: chat.map(str::to_string),
            model_usage: None,
            title_source: None,
        };

        // Four rows, activity stamps ascending with the index: s-0 and s-3 are
        // bound to chat-1, s-1 to another chat, s-2 to nothing.
        for (i, (sid, chat)) in
            [("s-0", Some("chat-1")), ("s-1", Some("chat-2")), ("s-2", None), ("s-3", Some("chat-1"))]
                .iter()
                .enumerate()
        {
            write_session_meta(&conv, &meta(sid, *chat, &format!("2026-01-0{}T00:00:00Z", i + 1)))
                .unwrap();
        }

        let bound_to_chat1: MetaFilter =
            Box::new(|m: &SessionMeta| m.chat_session_id.as_deref() == Some("chat-1"));

        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            Some(1),
            Some(10),
            SessionScope::Unfiltered,
            None,
            Some(bound_to_chat1),
        )
        .await
        .unwrap();
        assert_eq!(
            sessions.into_iter().map(|s| s.session_id).collect::<Vec<_>>(),
            // Newest first, as every listing is — the filter did not reorder.
            vec!["s-3", "s-0"]
        );
        assert_eq!(total, 2, "the count is the filtered set, not the 4 rows on disk");

        // The unfiltered call is unchanged: no parameter, no narrowing.
        let (sessions, total, _) = scan_sessions_async_filtered(
            conv.clone(),
            Some(1),
            Some(10),
            SessionScope::Unfiltered,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(total, 4);
        assert_eq!(sessions.len(), 4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── ADR-106 D2/D4: the round index through the real write funnel ───────

    /// Only the writer thread knows a line's data index at the moment it lands,
    /// so the round coordinates have to be recorded there. This drives the real
    /// funnel — stamp, append, close — and reads the side table back.
    #[tokio::test]
    async fn round_index_records_coordinates_and_outcome() {
        let session = make_test_session();
        session.begin_round("r:round-1");
        session.append_message_with_id("user", "hello", None, Some("u-1".to_string()));
        session.append_message("assistant", "the answer", None);
        session.end_round(
            "completed",
            Some(serde_json::json!({ "kind": "pause", "request_id": "q1" })),
        );
        // After the round is closed the stamp is released, so this row belongs to
        // no round — D2 forbids a round absorbing rows it did not produce.
        session.append_message("system", "out of turn", None);
        session.flush_pending().await.unwrap();

        // D2: membership is explicit metadata on the entry, not inferred order.
        let page = read_messages_paginated(session.session_path(), 0, 10, false).unwrap();
        let round_of = |i: usize| {
            page.messages[i]
                .metadata
                .as_ref()
                .and_then(|m| m.get(crate::rounds::META_KEY_ROUND_ID))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        assert_eq!(round_of(0).as_deref(), Some("r:round-1"), "user row");
        assert_eq!(round_of(1).as_deref(), Some("r:round-1"), "assistant row");
        assert_eq!(round_of(2), None, "row written outside the turn is unstamped");

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:round-1")
            .unwrap()
            .expect("the round the turn produced");
        assert_eq!((rec.user, rec.answer), (Some(0), Some(1)));
        assert!(rec.terminal);
        assert_eq!(rec.status.as_deref(), Some("completed"));
        assert_eq!(rec.card.as_ref().unwrap()["request_id"], "q1");

        // D4: the projection resolves those two coordinates out of the transcript.
        let p = crate::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("round is projectable");
        assert_eq!(p.user.as_ref().unwrap().body, "hello");
        assert_eq!(p.answer.as_ref().unwrap().body, "the answer");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1);
    }

    /// A round must be answerable by the projection read the moment its Chat
    /// reference row is visible — that row is what triggers the block's read, so
    /// index-then-reference is the only order in which the first read cannot see a
    /// round the index has never heard of (which the chat then caches as the block's
    /// permanent "this run is no longer available"). This drives the real funnel:
    /// announce, project, then close a round that never wrote a row.
    #[tokio::test]
    async fn an_announced_round_is_answerable_before_its_first_row() {
        let session = make_test_session();
        session.announce_round("r:m-9");

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:m-9")
            .unwrap()
            .expect("the round is in the index before any row exists");
        assert_eq!(rec.user, None, "no coordinate: the opener is not written yet");
        assert!(!rec.terminal);
        assert_eq!(
            session.active_round_id().as_deref(),
            Some("r:m-9"),
            "the writer tracks the announced round, so its outcome can still land"
        );

        let p = crate::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("an announced round is not a hole");
        assert!(p.user.is_none() && p.answer.is_none());
        assert!(!p.terminal, "open ⇒ the surface reads it as pending and re-reads");
        assert_eq!(p.status, crate::rounds::STATUS_IN_PROGRESS);

        // A turn that dies before writing its opener still owes the Chat the outcome.
        // The snapshot used to be refused as "for a round the writer does not hold",
        // which left the round open forever.
        session.begin_round("r:m-9");
        session.end_round("failed", None);
        session.flush_pending().await.unwrap();

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:m-9")
            .unwrap()
            .unwrap();
        assert!(rec.terminal, "the round settles even with no rows");
        assert_eq!(rec.status.as_deref(), Some("failed"));
        let p = crate::rounds::project(session.session_path(), &rec)
            .unwrap()
            .expect("a recorded round is never a hole");
        assert!(p.user.is_none());
        assert_eq!(p.status, "failed");
    }

    /// A re-delivery announces a round the transcript already wrote: the coordinate
    /// must survive untouched, or the block would lose the message it already shows.
    #[tokio::test]
    async fn announcing_a_known_round_keeps_its_coordinate() {
        let session = make_test_session();
        session.begin_round("r:m-1");
        session.append_message("user", "hello", None);
        session.end_round("completed", None);
        session.flush_pending().await.unwrap();
        let rounds_before = fold_round_count(session.rounds_index_path());

        session.announce_round("r:m-1");

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .unwrap();
        assert_eq!(rec.user, Some(0), "the recorded opener survives the re-delivery");
        assert!(rec.terminal);
        assert_eq!(
            fold_round_count(session.rounds_index_path()),
            rounds_before,
            "no second record for the same round"
        );
    }

    /// An announced round that a later round pre-empts is closed as interrupted
    /// rather than left open: a block that can never settle is its own lie.
    #[tokio::test]
    async fn a_pre_empted_announcement_is_closed_not_left_open() {
        let session = make_test_session();
        session.announce_round("r:a");
        session.announce_round("r:b");

        let a = crate::rounds::read_record(session.rounds_index_path(), "r:a")
            .unwrap()
            .unwrap();
        assert!(a.terminal);
        assert_eq!(a.status.as_deref(), Some(crate::rounds::STATUS_INTERRUPTED));
        assert_eq!(a.user, None);
        assert_eq!(session.active_round_id().as_deref(), Some("r:b"));
    }

    /// A second round must not rewrite the first one's outcome: the writer forgets
    /// a round once it published a terminal snapshot, so the pre-emption closure
    /// cannot fire for it.
    #[tokio::test]
    async fn a_second_round_leaves_the_closed_one_alone() {
        let session = make_test_session();
        session.begin_round("r:round-1");
        session.append_message("user", "first", None);
        session.end_round("completed", None);
        session.begin_round("r:round-2");
        session.append_message("user", "second", None);
        session.end_round("aborted", None);
        session.flush_pending().await.unwrap();

        let first = crate::rounds::read_record(session.rounds_index_path(), "r:round-1")
            .unwrap()
            .unwrap();
        assert_eq!(first.status.as_deref(), Some("completed"));
        assert_ne!(first.status.as_deref(), Some(crate::rounds::STATUS_INTERRUPTED));
        let second = crate::rounds::read_record(session.rounds_index_path(), "r:round-2")
            .unwrap()
            .unwrap();
        assert_eq!((second.user, second.status), (Some(1), Some("aborted".to_string())));
        assert_eq!(fold_round_count(session.rounds_index_path()), 2);
    }

    /// A round parked on a card is **not** closed, and the turn that answers it
    /// continues the same round (ADR-106 D2) — otherwise one logical execution
    /// would split across two Chat blocks. This drives the funnel exactly the way
    /// `AgentLoop::run` does it: a non-terminal snapshot, a re-arm with the id the
    /// writer still holds, then one explicit close.
    #[tokio::test]
    async fn a_waiting_round_continues_in_the_same_block() {
        let session = make_test_session();
        session.begin_round("r:m-1");
        session.append_message_with_id("user", "改一下分页", None, Some("m-1".to_string()));
        session.append_message("assistant", "需要确认范围", None);
        session.snapshot_round(
            "waiting",
            Some(serde_json::json!({ "kind": "pause", "request_id": "r:m-1" })),
        );
        session.flush_pending().await.unwrap();

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .expect("the parked round is described");
        assert!(!rec.terminal, "a parked round is not closed");
        assert_eq!(rec.status.as_deref(), Some("waiting"));
        assert_eq!(rec.card.as_ref().unwrap()["kind"], "pause");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1);

        // The answering turn re-arms the round the writer holds rather than
        // minting one after its own inbound id — which is why the reference row
        // is written at the turn boundary and not at the transport.
        assert_eq!(session.active_round_id().as_deref(), Some("r:m-1"));
        session.begin_round("r:m-1");
        session.append_message_with_id("user", "就按 A 方案", None, Some("m-2".to_string()));
        session.append_message("assistant", "已完成", None);
        session.end_round("completed", None);
        session.flush_pending().await.unwrap();

        let rec = crate::rounds::read_record(session.rounds_index_path(), "r:m-1")
            .unwrap()
            .expect("the round survives its own answer");
        assert!(rec.terminal);
        assert_eq!(rec.status.as_deref(), Some("completed"));
        assert_eq!(rec.user, Some(0), "the block keeps the user row it opened on");
        assert_eq!(rec.answer, Some(3), "a round's answer is its latest assistant row");
        assert_eq!(rec.card, None, "a closed round must not come back asking");
        assert_eq!(fold_round_count(session.rounds_index_path()), 1, "one round, not two");
    }

    /// A turn with neither an inbound id nor a parked round runs **unstamped**.
    /// `mint_round_id("")` falls back to a random UUID, and a round nobody can
    /// re-address (and no Chat row can ever reference) is worse than no round, so
    /// `run` opens nothing. The writer's half of that guard: unstamped rows create
    /// no round record at all.
    #[tokio::test]
    async fn an_unstamped_turn_writes_no_round() {
        let session = make_test_session();
        session.append_message("user", "no id on this transport", None);
        session.append_message("assistant", "still answered", None);
        session.flush_pending().await.unwrap();

        assert!(
            crate::rounds::fold(session.rounds_index_path())
                .unwrap()
                .is_empty(),
            "a turn outside a round must not invent one"
        );
        assert_eq!(session.active_round_id(), None);
    }

    /// How many rounds the side table describes.
    fn fold_round_count(path: &Path) -> usize {
        crate::rounds::fold(path).unwrap().len()
    }

    // ── t-01412679: explore-stub projection ──────────────────────────

    fn stub_entry(role: &str, content: &str, metadata: Option<serde_json::Value>) -> ConversationEntry {
        ConversationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            ts: "2026-01-01T12:00:00.000Z".to_string(),
            role: role.to_string(),
            content: content.to_string(),
            metadata,
            kind: None,
        }
    }

    fn indexed(entries: Vec<ConversationEntry>) -> Vec<(u64, ConversationEntry)> {
        entries.into_iter().enumerate().map(|(i, e)| (i as u64, e)).collect()
    }

    // ── RecordIdentity: one author for the block structure ──────────────

    #[test]
    fn record_tracker_groups_a_run_under_its_first_row() {
        let user = stub_entry("user", "go", None);
        let user_id = user.id.clone();
        let thought = stub_entry("thought", "reasoning", None);
        let run_id = thought.id.clone();
        let mut tracker = RecordTracker::new();
        let ids: Vec<RecordIdentity> = vec![
            user,
            thought,
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "bash"}))),
        ]
        .into_iter()
        .map(|e| tracker.observe(&e))
        .collect();

        // A bubble is a record of its own — named after itself, and settled.
        assert_eq!(ids[0].block_id, user_id);
        assert!(!ids[0].open);
        // Every row of the run reports the run's FIRST row id — that is the
        // value an explore stub carries as its `id`, so "the stub for my row" is
        // an identity test, not a range test.
        assert_eq!(ids[1].block_id, run_id);
        assert_eq!(ids[2].block_id, run_id);
        assert_eq!(ids[3].block_id, run_id);
        assert!(ids[1].open && ids[2].open && ids[3].open);
    }

    #[test]
    fn record_tracker_closes_a_run_at_a_barrier_and_opens_a_new_one() {
        let mut tracker = RecordTracker::new();
        let first = stub_entry("tool_call", "{}", None);
        let first_id = first.id.clone();
        let answer = stub_entry("assistant", "answer", None);
        let second = stub_entry("thought", "again", None);
        let second_id = second.id.clone();

        assert_eq!(tracker.observe(&first).block_id, first_id);
        let barrier = tracker.observe(&answer);
        assert_eq!(barrier.block_id, answer.id);
        assert!(!barrier.open, "a bubble is a complete record");
        assert_eq!(
            tracker.observe(&second).block_id,
            second_id,
            "the row after a barrier opens a NEW block"
        );
    }

    #[test]
    fn record_tracker_never_opens_a_run_on_a_hidden_row() {
        // A hidden row outside a run is not a record at all (the page drops it),
        // so it must not become the id of the run that follows it — that id is
        // the stub's `id`, and the stub would then name a row no reader has.
        let mut tracker = RecordTracker::new();
        let hidden = stub_entry(
            "tool_result",
            "<tool_image>",
            Some(serde_json::json!({"internal": true})),
        );
        let member = stub_entry("tool_call", "{}", None);
        let member_id = member.id.clone();
        assert_eq!(tracker.observe(&hidden).block_id, hidden.id);
        assert_eq!(tracker.observe(&member).block_id, member_id);
    }

    #[test]
    fn annotate_record_identities_reports_open_only_at_the_log_end() {
        let rows = [
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", None),
        ];
        // The window ends with the log: the trailing run is genuinely open.
        let open = annotate_record_identities(rows.iter(), true);
        assert!(open.last().unwrap().open);
        // A window that ends before the log cannot know: the barrier that closes
        // the run may sit one row past the edge, so it must not claim "open"
        // (that claim is what kept finished runs spinning as "exploring").
        let closed = annotate_record_identities(rows.iter(), false);
        assert!(closed.iter().all(|id| !id.open));
        assert_eq!(open[1].block_id, closed[1].block_id);
    }

    #[test]
    fn annotate_record_identities_closes_a_run_a_later_barrier_followed() {
        // Only the window's LAST record can be open. A run the reader has
        // already seen answered is settled, even though the window reaches the
        // log's end — `observe` alone cannot know that, so the identity pass
        // looks ahead for the closing barrier.
        let rows = [
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", None),
            stub_entry("assistant", "answer", None),
            stub_entry("thought", "more", None),
        ];
        let ids = annotate_record_identities(rows.iter(), true);
        assert!(!ids[0].open, "the assistant bubble closes the first run");
        assert!(!ids[1].open);
        assert!(!ids[2].open, "a barrier is its own settled record");
        assert!(ids[3].open, "nothing follows the last run");
        assert_eq!(ids[0].block_id, ids[1].block_id);
        assert_ne!(ids[2].block_id, ids[0].block_id);
    }

    #[test]
    fn annotate_record_identities_matches_the_stub_id_over_a_collapsed_run() {
        // The page's two projections must agree: a stub's `id` IS the block id
        // the same run's raw rows report. That equality is what lets the client
        // drop raw rows a stub already speaks for without any coordinate math.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "bash"}))),
            stub_entry("assistant", "answer", None),
        ]);
        let raw_ids = annotate_record_identities(entries.iter().map(|(_, e)| e), false);
        let stubs = collapse_explore_runs(entries, false);
        let stub = stubs
            .iter()
            .find(|e| e.kind.as_deref() == Some(ENTRY_KIND_EXPLORE_STUB))
            .expect("the run collapses");
        assert_eq!(raw_ids[1].block_id, stub.id);
        assert_eq!(raw_ids[2].block_id, stub.id);
        assert_eq!(raw_ids[3].block_id, stub.id);
        assert_ne!(raw_ids[0].block_id, stub.id);
        assert_ne!(raw_ids[4].block_id, stub.id);
    }

    #[test]
    fn collapse_explore_runs_folds_contiguous_run() {
        let first = stub_entry("user", "go", None);
        let thought = stub_entry("thought", "a very long reasoning text", None);
        let run_first_id = thought.id.clone();
        let entries = indexed(vec![
            first,
            thought,
            stub_entry("tool_call", r#"{"path":"a.rs"}"#, Some(serde_json::json!({"tool_name": "file_read", "tool_call_id": "c1"}))),
            stub_entry("tool_result", "ok", Some(serde_json::json!({"tool_name": "file_read", "tool_call_id": "c1"}))),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("assistant", "answer", None),
        ]);

        // Mid-log page (`false`): the run is followed by a bubble, so the
        // tail rule is irrelevant here.
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 3, "user, one stub, assistant");
        assert_eq!(out[0].role, "user");
        assert_eq!(out[2].role, "assistant");

        let stub = &out[1];
        assert_eq!(stub.kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        // The stub carries NO content — that is the payload this whole
        // projection exists to remove from the page.
        assert!(stub.content.is_empty());
        let meta = stub.metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(1));
        assert_eq!(meta["end"], serde_json::json!(6));
        assert_eq!(meta["raw_count"], serde_json::json!(5));
        assert_eq!(
            meta["steps"],
            serde_json::json!(3),
            "rendered entries: 1 thought + 2 tool invocations — the two              tool_result rows belong to their calls and add no step"
        );
        assert_eq!(
            meta["tools"],
            serde_json::json!(["file_read", "bash"]),
            "tool_call names in log order; tool_result rows never add a name"
        );
        assert!(meta.get("tools_truncated").is_none());
        assert_eq!(stub.id, run_first_id, "stub carries the run's first row id");
    }

    #[test]
    fn collapse_explore_runs_counts_a_result_whose_call_the_reader_cannot_see() {
        // The chip's number must equal what expanding the block shows. A
        // `tool_result` renders inside its call ONLY when that call is visible;
        // with the call row hidden (`image_read` writes one) the reader's
        // pairing finds nothing to attach it to and renders it standalone — so
        // it is a step, and a "(0 步)" chip over a block full of rows is the
        // count disagreeing with the block, not a cosmetic detail.
        let entries = indexed(vec![
            stub_entry("thought", "let me look", None),
            stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({
                    "tool_name": "image_read",
                    "tool_call_id": "h1",
                    "internal": true
                })),
            ),
            stub_entry(
                "tool_result",
                "image",
                Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "h1"})),
            ),
            stub_entry("assistant", "answer", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let stub = out
            .iter()
            .find(|e| e.kind.as_deref() == Some(ENTRY_KIND_EXPLORE_STUB))
            .expect("the run collapses");
        let meta = stub.metadata.as_ref().unwrap();
        assert_eq!(
            meta["steps"],
            serde_json::json!(2),
            "1 thought + 1 standalone result: the hidden call owns nothing visible"
        );
    }

    #[test]
    fn collapse_explore_runs_forwards_the_run_artifact_facts() {
        // The turn-end deliverables banner is derived by the CLIENT from the
        // producing tool_result rows. Folding them away must not fold the facts
        // away too: a history page would then show no banner at all while the
        // live turn showed one, i.e. the same turn reconstructed differently
        // from the same transcript.
        //
        // Forwarded verbatim (minus the pairing keys), one element per
        // fact-carrying row, in log order — the transport does not interpret
        // them (ADR-119: display policy is the client's).
        let doc = serde_json::json!({
            "doc_id": "doc-abc",
            "path": "研发/纪要.md",
            "name": "纪要",
            "version": 2
        });
        let produced = serde_json::json!([{
            "workspace_id": "ws-1",
            "rel_path": "out/report.md",
            "mime": "text/markdown",
            "bytes": 42,
            "created": true
        }]);
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "mcp_x__doc_write", "tool_call_id": "c1"}))),
            stub_entry(
                "tool_result",
                "ok",
                Some(serde_json::json!({
                    "tool_name": "mcp_x__doc_write",
                    "tool_call_id": "c1",
                    "doc": doc,
                })),
            ),
            // A call that produced nothing carries no fact: it must not add an
            // element (the row payload stays as light as the fold promised).
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c2"}))),
            stub_entry(
                "tool_result",
                "written",
                Some(serde_json::json!({
                    "tool_name": "file_write",
                    "tool_call_id": "c3",
                    "produced": produced,
                })),
            ),
            stub_entry("assistant", "answer", None),
        ]);

        let out = collapse_explore_runs(entries, false);
        let meta = out[1].metadata.as_ref().unwrap();
        let facts = meta["facts"].as_array().expect("stub must carry the run's facts");
        assert_eq!(facts.len(), 2, "one element per fact-carrying row: {facts:?}");
        assert_eq!(facts[0]["doc"], doc);
        assert_eq!(facts[1]["produced"], produced);
        // The pairing keys are the detail read's business, not the banner's;
        // forwarding metadata verbatim would make every element carry them.
        assert!(facts[0].get("tool_name").is_none(), "{facts:?}");
        assert!(facts[0].get("tool_call_id").is_none(), "{facts:?}");
    }

    #[test]
    fn a_run_without_artifact_facts_carries_no_facts_key() {
        // Absence, not an empty array: a page of plain tool calls must cost
        // exactly what it cost before this key existed, and a client can tell
        // "nothing produced" from "an older Runtime did not forward anything"
        // by the key being absent.
        let entries = indexed(vec![
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
            stub_entry("tool_result", "done", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
            stub_entry("assistant", "answer", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let meta = out[0].metadata.as_ref().unwrap();
        assert!(meta.get("facts").is_none(), "no facts key on a bare run: {meta}");
    }

    #[test]
    fn collapse_explore_runs_steps_counts_rendered_entries_not_raw_rows() {
        // Field report 1 (t-01412679): the chip read ~2x the truth for a
        // tool-heavy run and dropped by half on expand. 4 calls + their 4
        // results = 8 raw rows but 4 rendered entries; the same shape at the
        // reported 44 raw / 26 rendered sizes (8 thoughts + 18 calls +
        // 18 results) must land on 26.
        let mut entries = Vec::new();
        for i in 0..4 {
            entries.push(stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{i}")})),
            ));
            entries.push(stub_entry(
                "tool_result",
                "done",
                Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{i}")})),
            ));
        }
        let out = collapse_explore_runs(indexed(entries), false);
        assert_eq!(out.len(), 1);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["raw_count"], serde_json::json!(8));
        assert_eq!(meta["steps"], serde_json::json!(4));

        let mut big = Vec::new();
        let mut id = 0;
        for round in 0..8 {
            big.push(stub_entry("thought", "t", None));
            // 8 thoughts + 18 calls + 18 results = 44 raw rows, 26 rendered.
            for _ in 0..if round < 6 { 3 } else { 0 } {
                big.push(stub_entry(
                    "tool_call",
                    "{}",
                    Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{id}")})),
                ));
                big.push(stub_entry(
                    "tool_result",
                    "done",
                    Some(serde_json::json!({"tool_name": "bash", "tool_call_id": format!("c{id}")})),
                ));
                id += 1;
            }
        }
        let out = collapse_explore_runs(indexed(big), false);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["raw_count"], serde_json::json!(44));
        assert_eq!(meta["steps"], serde_json::json!(26));
    }

    #[test]
    fn collapse_explore_runs_stub_keeps_first_row_identity() {
        // The frontend derives an explore block's cache key from the run's
        // FIRST row id (`block-${items[0].id}`). The stub must carry that id
        // so stub / raw / live paths share one key.
        let first = stub_entry("thought", "reasoning", None);
        let first_id = first.id.clone();
        let first_ts = first.ts.clone();
        let entries = indexed(vec![
            first,
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, first_id);
        assert_eq!(out[0].ts, first_ts);
        assert_eq!(out[0].role, "assistant", "legacy role-switching readers must not meet an unknown role");
    }

    #[test]
    fn collapse_explore_runs_breaks_on_gaps_and_non_explore_rows() {
        // A coordinate gap (corrupt line skipped by the reader) must end a
        // run: a stub may never advertise rows the page reader did not see.
        let a = stub_entry("thought", "t1", None);
        let b = stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "x"})));
        let c = stub_entry("thought", "t2", None);
        let d = stub_entry("tool_result", "r", Some(serde_json::json!({"tool_name": "x"})));
        let entries = vec![(0u64, a), (1, b), (3, c), (4, d)];
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 2, "two stubs, the gap split them");
        assert_eq!(out[0].metadata.as_ref().unwrap()["end"], serde_json::json!(2));
        assert_eq!(out[1].metadata.as_ref().unwrap()["start"], serde_json::json!(3));
        assert_eq!(out[1].metadata.as_ref().unwrap()["end"], serde_json::json!(5));
    }

    #[test]
    fn collapse_explore_runs_hidden_row_does_not_split_a_run() {
        // The reported bug: `image_read` appends a `metadata.internal = true`
        // user row mid-run (its `<tool_image>` feedback), and a run split at
        // that row reached the client as two adjacent chips — the first of
        // which reads "exploring…" forever, because a chip only says "explored"
        // when a non-explore block follows it.
        //
        // A hidden row is not a record: it is swallowed by the run it sits in
        // (the span must cover it — `start` / `end` are raw coordinates), it
        // contributes no step, and it never reaches the page.
        let mut internal = stub_entry("user", "<tool_image path=\"x\"/>", None);
        internal.metadata = Some(serde_json::json!({ META_KEY_INTERNAL: true }));
        let entries = indexed(vec![
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "i1"}))),
            stub_entry("tool_result", "r", Some(serde_json::json!({"tool_name": "image_read", "tool_call_id": "i1"}))),
            internal,
            stub_entry("thought", "looks good", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 1, "one run, one stub — never two halves");
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(0));
        assert_eq!(meta["end"], serde_json::json!(5), "the span still covers the hidden row");
        assert_eq!(meta["raw_count"], serde_json::json!(5));
        assert_eq!(meta["steps"], serde_json::json!(3), "1 call + 1 thought + 1 call");
        assert_eq!(meta["tools"], serde_json::json!(["image_read", "bash"]));
    }

    #[test]
    fn collapse_explore_runs_drops_a_hidden_row_outside_a_run() {
        // A page is the reader's transcript: a hidden row between two bubbles is
        // nobody's record, so it does not survive as one.
        let mut internal = stub_entry("user", "<tool_image/>", None);
        internal.metadata = Some(serde_json::json!({ META_KEY_INTERNAL: true }));
        let entries = indexed(vec![
            stub_entry("assistant", "before", None),
            internal,
            stub_entry("assistant", "after", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        let contents: Vec<&str> = out.iter().map(|e| e.content.as_str()).collect();
        assert_eq!(contents, vec!["before", "after"]);
    }

    #[test]
    fn a_hidden_row_is_never_a_record_boundary() {
        // The record map decides where a page may start; a row the reader cannot
        // see must be passable, or the page is cut exactly where the reader sees
        // no cut (the two-chips shape again, this time from paging).
        let row = |role: &str, meta: Option<serde_json::Value>| {
            serde_json::to_vec(&stub_entry(role, "x", meta)).unwrap()
        };
        assert!(!continues_record_log_row(&row("user", None)));
        assert!(continues_record_log_row(&row("thought", None)));
        assert!(continues_record_log_row(&row(
            "user",
            Some(serde_json::json!({ META_KEY_INTERNAL: true }))
        )));
        assert!(continues_record_log_row(&row(
            "system",
            Some(serde_json::json!({ META_KEY_ROTATION_HANDOFF: true }))
        )));
    }

    #[test]
    fn collapse_explore_runs_caps_tools_list() {
        let mut entries: Vec<ConversationEntry> = Vec::new();
        for i in 0..60 {
            entries.push(stub_entry(
                "tool_call",
                "{}",
                Some(serde_json::json!({"tool_name": format!("t{}", i)})),
            ));
        }
        // Mid-log page: a page that ENDS on the run leaves it raw (see the
        // tail test below), so this fixture is explicitly not the tail.
        let out = collapse_explore_runs(indexed(entries), false);
        assert_eq!(out.len(), 1);
        let meta = out[0].metadata.as_ref().unwrap();
        assert_eq!(meta["tools"].as_array().unwrap().len(), 50);
        assert_eq!(meta["tools_truncated"], serde_json::json!(true));
        assert_eq!(meta["raw_count"], serde_json::json!(60));
    }

    #[test]
    fn snap_to_record_boundaries_never_cuts_a_run() {
        // 0 user | 1..3 run | 4 assistant | 5..6 run | 7 assistant
        let explore = [false, true, true, false, true, true, false, false];
        // A cut in the middle of the first run walks back to its first row…
        assert_eq!(snap_to_record_boundaries(&explore, 2, 3), (1, 3));
        // …and a cut at its last row walks forward to the run's end.
        assert_eq!(snap_to_record_boundaries(&explore, 0, 2), (0, 3));
        // Both edges inside one run → the page is exactly that run.
        assert_eq!(snap_to_record_boundaries(&explore, 2, 3), (1, 3));
        // A window that already starts and ends on boundaries is untouched.
        assert_eq!(snap_to_record_boundaries(&explore, 4, 7), (4, 7));
        // Whole-log window stays whole-log.
        assert_eq!(snap_to_record_boundaries(&explore, 0, 8), (0, 8));
        // Empty window is not widened.
        assert_eq!(snap_to_record_boundaries(&explore, 4, 4), (4, 4));
    }

    #[test]
    fn snap_to_record_boundaries_treats_a_hidden_row_as_passable() {
        // 0 user | 1..2 run | 3 HIDDEN | 4..5 run | 6 assistant. The bitmap marks
        // rows that CONTINUE a record, so the hidden row is `true`; a window edge
        // landing on it must walk outward exactly as it does inside a run, or the
        // page cuts a run the reader sees as one.
        let continues = [false, true, true, true, true, true, false];
        assert_eq!(snap_to_record_boundaries(&continues, 3, 4), (1, 6));
        assert_eq!(snap_to_record_boundaries(&continues, 1, 2), (1, 6));
        // A window that already sits on record edges is untouched.
        assert_eq!(snap_to_record_boundaries(&continues, 0, 1), (0, 1));
        assert_eq!(snap_to_record_boundaries(&continues, 6, 7), (6, 7));
    }

    #[test]
    fn paging_through_the_log_never_splits_a_run() {
        // The property the whole record-page design exists for: walk the log one
        // page at a time and every run must arrive as exactly ONE stub whose span
        // is one of the real runs. A partial run — the shape that painted one run
        // as two chips — cannot appear, and the offsets chain without a gap or an
        // overlap.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let row = |id: &str, i: usize, role: &str| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"{role}","content":"x"}}"#
            )
        };
        let hidden = |id: &str, i: usize| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"user","content":"<tool_image/>","metadata":{{"internal":true}}}}"#
            )
        };
        let lines = vec![
            row("r0", 0, "user"),
            row("r1", 1, "thought"),     // run A = [1,4)
            row("r2", 2, "tool_call"),
            row("r3", 3, "tool_result"),
            row("r4", 4, "assistant"),
            row("r5", 5, "thought"),     // run B = [5,9): its 7th row is a
            row("r6", 6, "tool_call"),   // HIDDEN row (the `image_read`
            row("r7", 7, "tool_result"), // `<tool_image>` feedback), which the
            hidden("r8", 8),             // reader must not see as a cut
            row("r9", 9, "assistant"),
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        let mut offset = 0u64;
        let mut seen: Vec<(u64, u64)> = Vec::new();
        let mut stubs: Vec<(u64, u64)> = Vec::new();
        let mut hidden_rows_shipped = 0;
        while offset < 10 {
            let page = read_messages_paginated_indexed(&path, offset, 2, false, PageUnit::Records)
                .unwrap();
            assert!(page.limit > 0, "paging must make progress at offset {offset}");
            assert_eq!(page.offset, offset, "pages chain without a gap");
            let span = page.limit as u64;
            seen.push((page.offset, page.offset + span));
            // The projection the reader gets (see `get_messages`'s Stub branch).
            let reaches_tail = page.reaches_log_tail();
            let records = collapse_explore_runs(page.messages, reaches_tail);
            for e in &records {
                if e.is_hidden() {
                    hidden_rows_shipped += 1;
                }
                if e.kind.as_deref() != Some(ENTRY_KIND_EXPLORE_STUB) {
                    continue;
                }
                let meta = e.metadata.as_ref().unwrap();
                stubs.push((
                    meta["start"].as_u64().unwrap(),
                    meta["end"].as_u64().unwrap(),
                ));
            }
            offset = page.offset + span;
        }
        assert_eq!(offset, 10, "the walk covers the whole log");
        assert_eq!(seen, vec![(0, 4), (4, 9), (9, 10)], "no gap, no overlap");
        assert_eq!(
            stubs,
            vec![(1, 4), (5, 9)],
            "each run arrives once, as a whole — the hidden row does not split run B"
        );
        assert_eq!(
            hidden_rows_shipped, 0,
            "an invisible row is not a record: it never reaches the page"
        );
    }

    #[test]
    fn a_raw_window_opening_inside_a_run_keeps_the_runs_first_row_identity() {
        // Raw windows are not snapped to record boundaries, so one may open in
        // the middle of a run. The block id must still be the run's FIRST row:
        // identity is a property of the log, not of the window. Measured on a
        // live session log before the seed existed — a `tool_call` and its own
        // `tool_result` came back with different block ids because a page edge
        // sat between them, and one run reached the reader as two blocks.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let row = |id: &str, i: usize, role: &str| {
            format!(
                r#"{{"id":"{id}","ts":"2026-01-01T12:00:{i:02}.000Z","role":"{role}","content":"x"}}"#
            )
        };
        let lines = [
            row("r0", 0, "user"),
            row("r1", 1, "thought"), // run = [1,4)
            row("r2", 2, "tool_call"),
            row("r3", 3, "tool_result"),
            row("r4", 4, "assistant"),
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        // The whole log in one window: the run's first row opens it.
        let whole = read_messages_paginated_indexed(&path, 0, 10, false, PageUnit::Rows).unwrap();
        let whole_ids = annotate_record_identities_from(
            record_seed_at(&path, whole.offset),
            whole.messages.iter().map(|(_, e)| e),
            true,
        );
        assert_eq!(whole_ids[1].block_id, "r1");

        // A window whose first row is the run's THIRD row names the same block.
        let edge = read_messages_paginated_indexed(&path, 2, 2, false, PageUnit::Rows).unwrap();
        let edge_ids = annotate_record_identities_from(
            record_seed_at(&path, edge.offset),
            edge.messages.iter().map(|(_, e)| e),
            false,
        );
        assert_eq!(
            edge_ids.iter().map(|i| i.block_id.as_str()).collect::<Vec<_>>(),
            vec!["r1", "r1"],
            "a window edge is not a record boundary"
        );

        // And a window that really does open a record still opens one.
        let next = read_messages_paginated_indexed(&path, 4, 1, false, PageUnit::Rows).unwrap();
        let next_ids = annotate_record_identities_from(
            record_seed_at(&path, next.offset),
            next.messages.iter().map(|(_, e)| e),
            true,
        );
        assert_eq!(next_ids[0].block_id, "r4");
    }

    #[test]
    fn read_messages_paginated_indexed_returns_whole_runs() {
        // t-01412679: the page unit is the RECORD. Asking for a raw window that
        // straddles a run must return the whole run, with offset/limit echoing
        // the span actually covered — otherwise the client receives half a run
        // as a stub and half as raw rows and renders the run twice.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sess.jsonl");
        let lines = [
            r#"{"id":"r0","ts":"2026-01-01T12:00:00.000Z","role":"user","content":"go"}"#,
            r#"{"id":"r1","ts":"2026-01-01T12:00:01.000Z","role":"thought","content":"hmm"}"#,
            r#"{"id":"r2","ts":"2026-01-01T12:00:02.000Z","role":"tool_call","content":"{}","metadata":{"tool_name":"bash","tool_call_id":"c1"}}"#,
            r#"{"id":"r3","ts":"2026-01-01T12:00:03.000Z","role":"tool_result","content":"ok","metadata":{"tool_call_id":"c1"}}"#,
            r#"{"id":"r4","ts":"2026-01-01T12:00:04.000Z","role":"assistant","content":"done"}"#,
        ];
        std::fs::write(&path, lines.join("
") + "
").unwrap();

        // Ask for rows [1,3): the run is [1,4), so the page must be [1,4).
        let page = read_messages_paginated_indexed(&path, 1, 2, false, PageUnit::Records).unwrap();
        assert_eq!(page.offset, 1, "offset echoes the snapped start");
        assert_eq!(page.limit, 3, "limit echoes the span actually covered");
        assert_eq!(page.total, 5);
        let coords: Vec<u64> = page.messages.iter().map(|(i, _)| *i).collect();
        assert_eq!(coords, vec![1, 2, 3], "the whole run, no cut");

        // A window that ends inside the run also expands forward.
        let page = read_messages_paginated_indexed(&path, 0, 3, false, PageUnit::Records).unwrap();
        assert_eq!((page.offset, page.limit), (0, 4));
        assert_eq!(page.messages.len(), 4);
    }

    #[test]
    fn collapse_explore_runs_passes_bubbles_through() {
        let entries = indexed(vec![
            stub_entry("user", "hello", None),
            stub_entry("assistant", "hi", None),
            stub_entry("system", "notice", None),
        ]);
        let out = collapse_explore_runs(entries, false);
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|e| e.kind.is_none()), "no stubs without an explore run");
    }

    #[test]
    fn collapse_explore_runs_leaves_the_trailing_run_raw_at_log_tail() {
        // t-01412679 review C2. A page that holds the newest rows must NOT
        // collapse its trailing run: a pending authorization's `tool_call` is
        // the log's last row (the Desktop can only render Allow/Deny inside the
        // block that owns that row), and an open run keeps growing — a stub
        // frozen over it would duplicate the live rows it advertises.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "reasoning", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash", "tool_call_id": "c1"}))),
        ]);
        let at_tail = collapse_explore_runs(entries.clone(), true);
        assert_eq!(at_tail.len(), 3, "user + the raw run, nothing collapsed");
        assert!(at_tail.iter().all(|e| e.kind.is_none()));
        assert_eq!(at_tail[2].role, "tool_call", "the pending row stays addressable by tool_call_id");

        // Same rows, mid-log page: the run is behind us and collapses. This is
        // what makes the rule bounded — once the run finishes (a bubble
        // follows), it folds like any other.
        let mid_log = collapse_explore_runs(entries, false);
        assert_eq!(mid_log.len(), 2, "user + one stub");
        assert_eq!(mid_log[1].kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        assert_eq!(mid_log[1].metadata.as_ref().unwrap()["start"], serde_json::json!(1));
        assert_eq!(mid_log[1].metadata.as_ref().unwrap()["end"], serde_json::json!(3));
    }

    #[test]
    fn collapse_explore_runs_collapses_earlier_runs_at_log_tail() {
        // Only the TRAILING run is exempt: a finished run earlier in the newest
        // page still folds, so compression is not lost wholesale.
        let entries = indexed(vec![
            stub_entry("user", "go", None),
            stub_entry("thought", "old reasoning", None),
            stub_entry("tool_result", "ok", None),
            stub_entry("assistant", "first answer", None),
            stub_entry("tool_call", "{}", Some(serde_json::json!({"tool_name": "bash"}))),
        ]);
        let out = collapse_explore_runs(entries, true);
        assert_eq!(out.len(), 4, "user, stub, answer, raw trailing tool_call");
        assert_eq!(out[1].kind.as_deref(), Some(ENTRY_KIND_EXPLORE_STUB));
        assert_eq!(out[1].metadata.as_ref().unwrap()["start"], serde_json::json!(1));
        assert_eq!(out[1].metadata.as_ref().unwrap()["end"], serde_json::json!(3));
        assert_eq!(out[3].role, "tool_call");
        assert!(out[3].kind.is_none());
    }

    #[test]
    fn read_paginated_indexed_matches_plain_reader() {
        // The stub page and the raw page must agree on WHERE the window is —
        // one shared `window_for`, exercised through both readers.
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let path = conv_dir.join("coord.jsonl");
        let mut lines = String::new();
        for i in 0..10 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            lines.push_str(&format!(
                "{{\"id\":\"m{}\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"{}\",\"content\":\"c{}\"}}\n",
                i, role, i
            ));
        }
        std::fs::write(&path, &lines).unwrap();

        for (offset, limit, tail) in [(0u64, 3u32, false), (4, 3, false), (0, 3, true), (0, 100, true)] {
            let plain = read_messages_paginated(&path, offset, limit, tail).unwrap();
            let page = read_messages_paginated_indexed(&path, offset, limit, tail, PageUnit::Rows).unwrap();
            assert_eq!(plain.offset, page.offset, "offset echo diverged at ({offset},{limit},{tail})");
            assert_eq!(plain.total, page.total);
            assert_eq!(plain.limit, page.limit, "one window arithmetic, one echoed span");
            assert_eq!(plain.messages.len(), page.messages.len());
            for (slot, (di, e)) in page.messages.iter().enumerate() {
                assert_eq!(di, &((page.offset as usize + slot) as u64), "coordinate slid at slot {slot}");
                assert_eq!(e.id, plain.messages[slot].id);
            }
        }
    }

    #[test]
    fn read_paginated_indexed_survives_corrupt_line() {
        // The coordinate hazard `read_entries_indexed` documents, on the
        // page path: the row AFTER a corrupt line keeps its true coordinate,
        // so a stub built from it advertises the right range.
        let temp_dir = TempDir::new().unwrap();
        let conv_dir = temp_dir.path().join("conversations");
        std::fs::create_dir_all(&conv_dir).unwrap();
        let path = conv_dir.join("hole.jsonl");
        std::fs::write(
            &path,
            "{\"id\":\"m0\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"user\",\"content\":\"go\"}\n\
             not-json\n\
             {\"id\":\"m2\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"thought\",\"content\":\"t\"}\n\
             {\"id\":\"m3\",\"ts\":\"2026-01-01T12:00:00.000Z\",\"role\":\"tool_call\",\"content\":\"{}\",\"metadata\":{\"tool_name\":\"bash\"}}\n",
        )
        .unwrap();

        let page = read_messages_paginated_indexed(&path, 0, 10, false, PageUnit::Rows).unwrap();
        assert_eq!(page.total, 4, "the corrupt line still counts as a raw entry");
        assert_eq!(page.messages.len(), 3);
        assert_eq!(page.offset, 0);
        // The echoed span is the WINDOW, not the parsed rows: a hole must not
        // shorten the cursor (`next_offset = offset + limit`) — review C1.
        assert_eq!(page.limit, 4);
        assert!(page.reaches_log_tail(), "window covers the whole log");

        let out = collapse_explore_runs(page.messages, false);
        // user row, then a stub for [2,4) — coordinate 1 (the hole) is not
        // inside any advertised range.
        assert_eq!(out.len(), 2);
        let meta = out[1].metadata.as_ref().unwrap();
        assert_eq!(meta["start"], serde_json::json!(2));
        assert_eq!(meta["end"], serde_json::json!(4));
    }
}

