//! `DocumentService` trait — business operations on a single document.
//!
//! Audit point for optimistic-version concurrency (design §4 PUT / §5.4).
//! Every mutation that targets an existing document carries the caller's
//! `base_version`; a mismatch returns `DocError::VersionConflict` with the
//! `current_version` so the caller can decide whether to rebase or surface
//! a UI merge prompt.
//!
//! Implementations live in `document_impl.rs`; the API layer calls these
//! trait methods only.

use async_trait::async_trait;

use crate::error::Result;
use crate::service::grep::{GrepOutcome, GrepQuery};
use crate::types::{Ace, DocMeta, DocRead, ImportSource};

/// Input for creating a new document.
///
/// `parent_dir_id` is the directory to host the file. Title becomes both
/// the filename (sans `.md`) and `DocMeta.name` — they must agree at all
/// times (design §3.3).
#[derive(Debug, Clone)]
pub struct CreateDocumentInput {
    pub parent_dir_id: String,
    pub title: String,
    pub content: String,
    pub import: Option<ImportSource>,
    /// Trusted identity of the caller (design §9) — recorded on the new
    /// node so its creator may manage the ACL. `None` for synthesised /
    /// pre-ACL creations.
    pub creator: Option<String>,
}

/// Input for `DocumentService::update`.
///
/// `base_version` is the caller's view of the document version (design
/// §4). When it matches the on-disk version, the update is applied and
/// the new version is `base_version + 1`. When it doesn't, the call
/// fails with `DocError::VersionConflict { base_version, current_version }`.
#[derive(Debug, Clone)]
pub struct UpdateDocumentInput {
    pub base_version: u64,
    /// Optional new title (must remain equal to the filename stem).
    /// `None` keeps the existing title.
    pub title: Option<String>,
    pub content: String,
}

/// Input for [`DocumentService::create_file`] — one imported file.
///
/// Unlike a Markdown document, an imported file keeps its own extension and
/// its bytes verbatim: the library stores it as `{name}.{ext}` and serves it
/// back from `GET /docs/{id}/file`. `name` is the stem only; `ext` is
/// lowercase and must be in [`crate::types::IMPORTABLE_EXTS`].
#[derive(Debug, Clone)]
pub struct CreateFileInput {
    pub parent_dir_id: String,
    pub name: String,
    pub ext: String,
    pub bytes: Vec<u8>,
    /// Trusted identity of the caller (design §9). See
    /// [`CreateDocumentInput::creator`].
    pub creator: Option<String>,
}

/// Result of [`DocumentService::stat`] — metadata only, never the body.
///
/// Exists so callers can read `version` / `size_bytes` without paying for an
/// O(n) content transfer. Before this, the only way to learn a document's
/// version was `doc_pull`, which returned the whole body just to expose an
/// integer — the doc-library equivalent of having no `stat(2)`.
#[derive(Debug, Clone)]
pub struct DocStat {
    pub meta: DocMeta,
    /// Storage path **keyed by `dir_id`** (`dir-xxxx/纪要.md`, or `纪要.md`
    /// at the root) — the on-disk layout, not the agent's addressing space.
    /// `研发/纪要.md` is rendered by `service::DocPathRenderer`, the one place
    /// that owns the translation; the document service has no ancestor lookup
    /// and must not pretend to. **Never publish this string** at a boundary
    /// (R5) — it carries an internal id.
    pub path: String,
    /// Body size in bytes (UTF-8 encoded).
    pub size_bytes: u64,
}

/// Input for [`DocumentService::append`].
///
/// `base_version` is an optional optimistic guard: `Some(v)` fails with
/// `VersionConflict` unless the document is still at `v`; `None` appends to
/// whatever is current. Appending is what makes documents larger than a
/// single tool call writable — see the `doc_write` tool docs.
#[derive(Debug, Clone)]
pub struct AppendDocumentInput {
    pub base_version: Option<u64>,
    pub content: String,
}

/// A targeted replacement inside an existing document body.
///
/// The address is a **literal string** (`old_string`), not a line or character
/// range: a literal is self-verifying — if the document is not where the caller
/// thinks it is, the match fails loudly instead of splicing text into the wrong
/// place. `doc_read`'s paging windows are character offsets, so a range address
/// would also force every caller to keep two coordinate systems in agreement.
///
/// Matching rules (exact first, whitespace-flexible line fallback, CRLF
/// normalization) are [`acowork_core::textedit`] — character-for-character the
/// same rules the builtin `file_edit` tool applies to workspace files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentEdit {
    /// Text to find. Must be non-empty.
    pub old_string: String,
    /// Replacement text (empty deletes `old_string`).
    pub new_string: String,
    /// Replace every exact occurrence instead of requiring a unique match.
    pub replace_all: bool,
}

/// Input for [`DocumentService::edit`] — a [`DocumentEdit`] plus the caller's
/// optimistic guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditDocumentInput {
    /// Version the caller based its edit on. A mismatch fails with
    /// `DocError::VersionConflict` — same contract as
    /// [`UpdateDocumentInput::base_version`].
    pub base_version: u64,
    pub edit: DocumentEdit,
}

/// What an edit did, for the caller's response.
#[derive(Debug, Clone)]
pub struct EditOutcome {
    /// Document metadata after the bump.
    pub meta: DocMeta,
    /// Occurrences replaced (`1` unless `replace_all`).
    pub replaced: usize,
    /// The match needed the whitespace-flexible fallback, so the caller can
    /// tell its user the document's spacing differs from what it assumed.
    pub whitespace_flex: bool,
}

/// Result of [`DocumentService::preview_edit`] — the body an edit *would*
/// produce, without writing it.
///
/// The review flow models a content proposal as a whole document
/// (`UpdateRequest { content }`), so a reviewed edit has to be materialized
/// against the version it was based on before it is submitted.
#[derive(Debug, Clone)]
pub struct EditPreview {
    pub content: String,
    pub replaced: usize,
    pub whitespace_flex: bool,
}

/// Result of [`DocumentService::grep`] — where the query matched, plus the
/// metadata a caller needs to act on the hits.
#[derive(Debug, Clone)]
pub struct DocGrep {
    pub meta: DocMeta,
    pub outcome: GrepOutcome,
}

/// Service-trait contract. Methods are `async`; `Send + Sync` is required
/// so the impl can be shared via `Arc<dyn DocumentService>` in axum state.
#[async_trait]
pub trait DocumentService: Send + Sync {
    /// Look up a document by id and return its metadata + body.
    async fn read(&self, doc_id: &str) -> Result<DocRead>;

    /// Look up a document by id and return **metadata only** (no body read).
    /// Cheap enough to call on every write to fetch the current version.
    async fn stat(&self, doc_id: &str) -> Result<DocStat>;

    /// List documents under a directory (active / non-deleted only).
    async fn list(&self, dir_id: &str) -> Result<Vec<DocMeta>>;

    /// Is `name` (a document stem) already taken in `dir_id`? The one
    /// uniqueness rule `create` / `create_file` enforce on write, exposed so a
    /// caller that has the name but not the body yet (the upload endpoint can
    /// reject a duplicate before reading 64 MiB) asks the same question the
    /// write path answers.
    async fn name_taken(&self, dir_id: &str, name: &str) -> Result<bool>;

    /// Create a new document under `parent_dir_id`. Generates the
    /// `doc_id` server-side; the title must be a legal filename (see
    /// `path::validate_doc_name`).
    async fn create(&self, input: CreateDocumentInput) -> Result<DocMeta>;

    /// Import one **file** (pdf / docx / xlsx / pptx / image …) into
    /// `parent_dir_id`, bytes verbatim. Same name rules and uniqueness as
    /// [`DocumentService::create`]; the resulting entry carries
    /// `DocMeta.ext` and is read-only (no Markdown body to update).
    async fn create_file(&self, input: CreateFileInput) -> Result<DocMeta>;

    /// Copy one entry into `target_dir_id` as a **new** node: fresh
    /// `doc_id`, version 1, `creator` = the caller, no inherited ACL. The
    /// source is left untouched, so the two share nothing afterwards.
    ///
    /// `name` is the copy's stem, already resolved against the target by
    /// `service::copy::free_name` (so it carries the "副本" word and any
    /// numeric tail); a stem taken anyway answers [`DocError::NameConflict`]. An imported file's bytes are
    /// copied too, a Markdown document's body.
    async fn copy_doc(
        &self,
        doc_id: &str,
        target_dir_id: &str,
        name: &str,
        creator: Option<&str>,
    ) -> Result<DocMeta>;

    /// Absolute on-disk path of one entry's file — the byte source for
    /// `GET /docs/{id}/file`. Works for imported files and documents alike.
    async fn absolute_path(&self, doc_id: &str) -> Result<std::path::PathBuf>;

    /// Overwrite one imported file entry with new bytes — the write-back of an
    /// app that edited it in place (`PUT /docs/{id}/file`).
    ///
    /// Text documents are refused: they carry a versioned Markdown body and
    /// are written through [`DocumentService::update`], whose `base_version`
    /// guard this path would bypass.
    async fn save_file(&self, doc_id: &str, bytes: Vec<u8>) -> Result<DocMeta>;

    /// Apply a content update guarded by `base_version`. On mismatch
    /// returns `DocError::VersionConflict` with the current version so
    /// the caller can decide whether to rebase. May optionally rename
    /// the document in the same call (atomic: title + filename + meta
    /// move together).
    async fn update(&self, doc_id: &str, input: UpdateDocumentInput) -> Result<DocMeta>;

    /// Append `content` to the document body, bumping the version once.
    ///
    /// This is the primitive that makes documents larger than a single
    /// caller payload writable: the caller writes the first chunk with
    /// `create` / `update`, then appends the rest. Combined with `rename`
    /// (write to a temp name, then rename into place) it also gives an
    /// atomic publish — the filesystem's classic temp+rename pattern, with
    /// no draft/staging state in the library model.
    ///
    /// Not a "修改" primitive: appending grows one end of the body. Changing
    /// text that is already there is [`DocumentService::edit`].
    async fn append(&self, doc_id: &str, input: AppendDocumentInput) -> Result<DocMeta>;

    /// Replace a block **inside** an existing document body, bumping the
    /// version once.
    ///
    /// The point of this method is what it does *not* require: the caller never
    /// transfers the whole body. It reads the document as the caller of a
    /// `file_edit` would — an `old_string` it already knows plus a replacement —
    /// so editing a 50-page document costs the same as editing a line. The
    /// read-modify-write happens here, under the per-document lock
    /// ([`crate::service::doc_locks`]), and the resulting body is checked
    /// against the document ceiling before anything is written.
    ///
    /// Refused for an imported file (no Markdown body) and for a stale
    /// `base_version`. A failed match is `DocError::EditRejected` with the
    /// reason from the shared matcher, never a silent no-op.
    async fn edit(&self, doc_id: &str, input: EditDocumentInput) -> Result<EditOutcome>;

    /// Locate `query` inside the document body, returning matching lines with
    /// their line numbers and character offsets.
    ///
    /// This is the step before a targeted edit: it answers *where* without
    /// reading the body out, so the caller can build an exact `old_string` from
    /// one line instead of paging the whole document through its context to
    /// find the same text. `offset` skips matching lines (paging over hits, not
    /// over the body) and `max_matches` caps the page; the outcome still reports
    /// the full match-line count so a capped page is visible as such.
    ///
    /// Read-only, and refused for imported files (no Markdown body to scan).
    async fn grep(
        &self,
        doc_id: &str,
        query: &GrepQuery,
        offset: usize,
        max_matches: usize,
    ) -> Result<DocGrep>;

    /// Compute the body an [`DocumentService::edit`] would produce, without
    /// writing or bumping anything.
    ///
    /// Used by the review flow: a proposal is a whole document, so an edit that
    /// must be human-reviewed is materialized first and submitted as content.
    /// The result is **not** a commit — a concurrent writer may invalidate it,
    /// which the `base_version` check at apply time catches.
    async fn preview_edit(&self, doc_id: &str, edit: &DocumentEdit) -> Result<EditPreview>;

    /// Rename a document (both `DocMeta.name` and the `.md` filename
    /// move together; atomic on disk via the impl). Version-checked —
    /// stale `base_version` returns `DocError::VersionConflict`.
    async fn rename(&self, doc_id: &str, new_title: &str, base_version: u64) -> Result<DocMeta>;

    /// Place a document at `target_dir_id / new_name` — the single primitive
    /// behind *move*, *rename* and *replace*.
    ///
    /// `new_name: None` keeps the current name (a pure move). Within one
    /// directory, `Some(name)` is a rename; with `overwrite` it is also a
    /// replace. Atomicity is the impl's responsibility: the destination index
    /// is written first, then the file, then the source index, and every step
    /// has an inverse. When `overwrite` is `false` and the destination name is
    /// taken, the call fails with `NameConflict`; when it is `true`, the
    /// replaced body goes to the recycle bin (it is never simply unlinked).
    async fn move_doc(
        &self,
        doc_id: &str,
        target_dir_id: &str,
        new_name: Option<&str>,
        overwrite: bool,
    ) -> Result<DocMeta>;

    /// Delete a document: write `.md` to `.trash/` (or just unlink in v1)
    /// and mark `DocMeta.deleted = true`. The directory's `library.json`
    /// is rewritten atomically.
    async fn delete(&self, doc_id: &str) -> Result<()>;

    /// Re-apply an explicit ACL onto an existing document **without** the
    /// management gate. Used only by the restore path (a trash slot
    /// re-creates the doc, then reattaches its snapshotted ACL) — the
    /// user-facing ACL editor goes through `AclService::set`, which does
    /// enforce `manage`. `None` leaves the node inheriting.
    async fn set_restored_acl(&self, doc_id: &str, acl: Option<Vec<Ace>>) -> Result<()>;

    /// Absolute on-disk path of the document, relative to the library
    /// root (e.g. `"项目A/PRD.md"`). Used by search and move logic.
    async fn path_of(&self, doc_id: &str) -> Result<String>;
}
