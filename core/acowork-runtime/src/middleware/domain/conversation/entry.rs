//! Conversation entry model, transcript taxonomy, attachments, and message parts.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::log_index::{log_index_for, read_log_span_text, reconcile_log};

/// Format version for the JSONL conversation file.
///
/// v3 (current): replaces `last_input_tokens` / `last_output_tokens` with a
///   structured `tokens` field on `SessionMeta`. See ADR-027.
pub(super) const CONVERSATION_FORMAT_VERSION: u32 = 3;

/// Entry kind discriminator for `ConversationEntry.kind`.
pub const ENTRY_KIND_COMPACTION: &str = "compaction";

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
pub(super) fn hidden_flag(metadata: Option<&serde_json::Value>) -> bool {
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

/// How a compaction event was produced.
///
/// - [`Self::Llm`]: cache-preserving summary + 5-level retention (default).
/// - [`Self::ToolFold`]: LLM summary failed (Empty/Truncated); tool results
///   were folded oldest-first until the compression-ratio target. Not a
///   restore anchor — see [`ConversationSession::append_compaction_event`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionMode {
    #[default]
    Llm,
    ToolFold,
}

fn is_default_compaction_mode(mode: &CompactionMode) -> bool {
    matches!(mode, CompactionMode::Llm)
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
    /// the log, not on this value. Tool-fold fallback uses `0`.
    pub level: u8,
    /// Compaction model used (diagnostic only).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// History token estimate before compaction (diagnostic only).
    pub before_tokens: u64,
    /// History token estimate after compaction (diagnostic only).
    pub after_tokens: u64,
    /// How many LLM stream rounds the summarizer took (1 = first-shot text;
    /// more than 1 = tool-stub continuations). Diagnostic / UI only; absent
    /// on older events → 0.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub llm_rounds: u32,
    /// Production path: LLM summary (default) or tool-fold fallback.
    #[serde(default, skip_serializing_if = "is_default_compaction_mode")]
    pub mode: CompactionMode,
    /// Tool-fold only: how many assistant tool-rounds were folded.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub rounds_folded: u32,
    /// Tool-fold only: `tool_call_id`s whose results were replaced with
    /// placeholders. The restorer re-applies these on resume without
    /// moving `last_compaction_offset`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folded_tool_ids: Vec<String>,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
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
    /// see [`crate::service::attachment::on_disk_name`].
    FileUpload(FileUploadMeta),
    /// User-uploaded image (PNG/JPG). Filesystem blob is at
    /// `<work_dir>/files/<sanitized_stem>_<document_id>.<safe_ext>` —
    /// see [`crate::service::attachment::on_disk_name`].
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
    /// see [`crate::service::attachment::on_disk_name`]).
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
