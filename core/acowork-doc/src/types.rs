//! acowork-doc domain models — pure data, no behavior beyond serde + id gen.
//!
//! Mirrors design §3.2 (`library.json`) and §5.3 (`.requests/{id}.json`).
//! Serialization form hits disk verbatim — no transform layer in between.
//!
//! ## Layering (ADR-040 style)
//!
//! - `types.rs`  — data + id generation + cheap invariants
//! - `path.rs`   — canonicalization & id whitelist (next slice)
//! - `service/`  — traits + impls for CRUD, version concurrency, PR review
//! - `api/`      — HTTP handlers depend on service traits only

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ── Constants ─────────────────────────────────────────────────────────────

/// The root directory's special id — does **not** carry the `dir-` prefix.
pub const ROOT_DIR_ID: &str = "root";

pub const DOC_ID_PREFIX: &str = "doc-";
pub const DIR_ID_PREFIX: &str = "dir-";
pub const REQUEST_ID_PREFIX: &str = "r-";

fn default_schema_version() -> u32 {
    1
}

// ── ID type aliases ───────────────────────────────────────────────────────

pub type DocId = String;
pub type DirId = String;
pub type RequestId = String;

// ── ACL (design §9 node-level permissions) ────────────────────────────────

/// Permission tier on a library node. `Edit` implies `View`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AclRole {
    View,
    Edit,
}

impl AclRole {
    /// Wire name used in 403 `required` payloads and error messages.
    pub fn as_str(self) -> &'static str {
        match self {
            AclRole::View => "view",
            AclRole::Edit => "edit",
        }
    }
    /// `needed ⊑ held` check: an `Edit` grant satisfies a `View` demand,
    /// never the other way around.
    pub fn satisfies(self, needed: AclRole) -> bool {
        matches!(self, AclRole::Edit) || matches!(needed, AclRole::View)
    }
}

/// One access-control entry: a principal and the tier granted to it.
///
/// The principal is an opaque identity id: a user id (`u-alice`, ADR-076)
/// or an agent instance UUID (ADR-073 — the same value the MCP surface
/// passes as `actor`). Both live in one field because the check is an exact
/// string compare; nothing here inspects the shape.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Ace {
    pub principal: String,
    pub role: AclRole,
}

// ── Library kind (data-model marker) ──────────────────────────────────────

/// What role a directory plays in the tree.
///
/// The tree is one node type, but some nodes carry a *platform* meaning that
/// must survive a rename and must not be re-derived from a display name:
///
/// - [`LibraryKind::UserDocs`] — the single root-level library that holds one
///   personal directory per registered account (`Documents`).
/// - [`LibraryKind::UserHome`] — one account's personal directory inside it
///   (named by the user id, ADR-076).
/// - [`LibraryKind::ProjectDocs`] / [`LibraryKind::ProjectDir`] — the same
///   two-level shape for projects: one container (`Projects`) plus one
///   directory per project, named by the `project_id`. The roster comes from
///   PM (which owns project identity), the ACL is written here.
/// - [`LibraryKind::WorkflowDocs`] / [`LibraryKind::WorkflowDir`] — peer of
///   the project pair for workflows (`Workflows` / `w-…`).
///
/// Everything else is [`LibraryKind::Standard`]: a library or folder the user
/// created and may rename freely. `#[serde(default)]` on the field keeps every
/// pre-existing `library.json` valid — it simply reads back as `Standard`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LibraryKind {
    #[default]
    Standard,
    UserDocs,
    UserHome,
    /// The root-level library holding one directory per project
    /// (`Projects`) — the container PM's project writes provision.
    ProjectDocs,
    /// One project's directory inside it, named by the `project_id` so the
    /// path (`Projects/p-1a2b3c`) stays derivable from the id alone.
    ProjectDir,
    /// The root-level library holding one directory per workflow
    /// (`Workflows`) — peer of [`LibraryKind::ProjectDocs`].
    WorkflowDocs,
    /// One workflow's directory inside it, named by the `workflow_id`.
    WorkflowDir,
    /// One account's favorites directory inside its personal home
    /// (`Documents/u-alice/Favorites`, [`acowork_core::doc_layout::FAVORITES_DIR_NAME`]).
    /// A virtual directory: its `library.json` carries the favorites index and
    /// it never holds document files.
    UserFavorites,
}

impl LibraryKind {
    /// A platform-owned node: its ACL / placement is decided by the service,
    /// never by a rename or a user-authored PATCH.
    pub fn is_platform(self) -> bool {
        !matches!(self, LibraryKind::Standard)
    }

    /// Root shelf every authenticated caller may *view* (`Projects` /
    /// `Workflows`). The container keeps an empty ACL so Edit/manage stay
    /// admin-only; [`crate::service::acl::AclService`] opens View for these
    /// kinds so members see the shelf and nest under it instead of having
    /// titles flattened onto the doc root. `Documents` is deliberately not
    /// included — personal homes still surface as the synthesised
    /// "My Documents" entry.
    pub fn is_shared_shelf(self) -> bool {
        matches!(self, LibraryKind::ProjectDocs | LibraryKind::WorkflowDocs)
    }

    /// Serde `skip_serializing_if` target: `Standard` is the absent value, so
    /// an existing `library.json` and a freshly created one are byte-identical.
    pub fn is_standard(&self) -> bool {
        matches!(self, LibraryKind::Standard)
    }
}

// ── `library.json` top-level ──────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LibraryIndex {
    pub dir_id: DirId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<DirId>,
    #[serde(default)]
    pub files: Vec<DocMeta>,
    #[serde(default)]
    pub dirs: Vec<DirMeta>,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Who created this directory (user id / actor string). `None` for
    /// pre-ACL libraries and synthesised entries — only admins may then
    /// manage its permissions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Explicit ACL for this directory. `None` = inherit from the closest
    /// ancestor that sets one; no ancestor sets one = public (design §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<Vec<Ace>>,
    /// Library icon reference. Only meaningful on top-level nodes (a
    /// *library*, see [`DirMeta::icon`]); nested directories leave it
    /// `None`. Opaque UI key: a builtin glyph id (`book-open`) **or** a
    /// custom asset path (`{dir_id}/icon/icon-01.png`) from the library
    /// icon upload endpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Free-text library description. Same top-level-only scope as `icon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Which platform role this node plays — see [`LibraryKind`]. `Standard`
    /// for every user-created library / folder, so the field stays out of the
    /// JSON unless the service set it.
    #[serde(default, skip_serializing_if = "LibraryKind::is_standard")]
    pub kind: LibraryKind,
    /// Display label when it differs from the directory name — see
    /// [`DirMeta::display_name`]. `None` for every user-created node, so the
    /// field stays out of the JSON they already have on disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// One account's favorites **index** — links, not copies.
    ///
    /// Only a `LibraryKind::UserFavorites` directory fills this; every other
    /// `library.json` stays byte-identical (`skip_serializing_if` empty), which
    /// is the invariant this file's format has had from the start. Deliberately
    /// *not* part of `files[]`: startup reconciliation marks `files[]` entries
    /// whose file is missing as `deleted`, which would silently destroy links.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favorites: Vec<FavoriteLink>,
}

/// One entry of the favorites index: a link to a document, resolved at read
/// time (never a copy of it).
///
/// `doc_id` is stable across rename and move (`DocumentService::move_doc`
/// keeps it), which is exactly what makes this a link. `dir_id` is the
/// directory the document lived in when it was favorited — a read shortcut,
/// not an authority: a stale pointer costs one batched re-resolve, and a
/// missing document is told apart from a moved one by still being present in
/// that directory's index (with `deleted = true`).
///
/// The name and timestamps are deliberately **not** stored: they must be the
/// current truth, or a rename would leave a stale title in the favorites list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FavoriteLink {
    pub doc_id: DocId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir_id: Option<DirId>,
    pub added_at: DateTime<Utc>,
}

impl LibraryIndex {
    pub fn root() -> Self {
        Self {
            dir_id: ROOT_DIR_ID.to_string(),
            parent: None,
            files: vec![],
            dirs: vec![],
            schema_version: default_schema_version(),
            creator: None,
            acl: None,
            icon: None,
            description: None,
            kind: LibraryKind::Standard,
            display_name: None,
            favorites: Vec::new(),
        }
    }
}

// ── File metadata ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocMeta {
    pub doc_id: DocId,
    pub name: String,
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import: Option<ImportSource>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
    /// Who created this document (user id / actor string). See
    /// [`LibraryIndex::creator`] for the `None` semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Explicit ACL (same inheritance contract as
    /// [`LibraryIndex::acl`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<Vec<Ace>>,
    /// Original extension (lowercase, no dot) of an **imported file**. `None`
    /// = a Markdown document (`{name}.md`). An imported file keeps its own
    /// bytes on disk (`{name}.{ext}`) and is read-only: it has no Markdown
    /// body to edit, and the bytes are served by `GET /docs/{id}/file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    /// On-disk size of this document's file, in bytes.
    ///
    /// A **read-time projection**, not a stored fact: the library index keeps
    /// it `None` (the file it describes is the source of truth, and a size in
    /// `library.json` would go stale the moment anything wrote the file
    /// outside the service). The listing and read paths fill it from
    /// `fs::metadata` on the entry they are already holding a path for, so the
    /// value can never be older than the response carrying it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_size_bytes: Option<u64>,
    /// Human path of this document (`研发/纪要.md`) — another read-time
    /// projection, filled only where the response carries entries from
    /// *different* directories and the client has no tree context to derive it
    /// from: the favorites listing. Normal listings leave it `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Whether **the caller** has this document in their favorites.
    ///
    /// Per-caller, therefore another read-time projection: `library.json` never
    /// stores it (skipped while `false`, and the only writers of an index load
    /// it fresh from disk, where it is always `false`). Listings fill it from
    /// the caller's favorites index so a row can paint its heart without a
    /// request per row; the favorites listing itself sets it on everything it
    /// returns.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favorited: bool,
}

impl DocMeta {
    pub fn new(
        doc_id: DocId,
        name: String,
        import: Option<ImportSource>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            doc_id,
            name,
            version: 1,
            import,
            created_at: now,
            updated_at: now,
            deleted: false,
            creator: None,
            acl: None,
            ext: None,
            file_size_bytes: None,
            path: None,
            favorited: false,
        }
    }

    /// On-disk file name: `{name}.{ext}` for an imported file, `{name}.md`
    /// for a Markdown document. The single place that rule lives — every
    /// path the service builds goes through here.
    pub fn file_name(&self) -> String {
        format!("{}.{}", self.name, self.ext.as_deref().unwrap_or("md"))
    }

    /// Whether this entry is an imported file (bytes) rather than an
    /// editable Markdown document.
    pub fn is_file(&self) -> bool {
        self.ext.is_some()
    }
}

// ── Imported files (upload) ───────────────────────────────────────────────

/// What an uploaded extension means for the library.
pub struct ImportKind {
    /// `Content-Type` used when the bytes are served back.
    pub mime: &'static str,
    /// Text formats become an ordinary Markdown document on import (the doc
    /// library has no plain-text editor); everything else is stored verbatim
    /// as a file entry.
    pub as_text: bool,
}

/// The one extension table: what `POST /docs/import` accepts and how each
/// kind is handled. Keep in sync with the Desktop's file picker list
/// (`apps/acowork-desktop/src/lib/doc-api.ts::DOC_IMPORT_EXTS`); the desktop test
/// `docImportExts.consistency.test.ts` compares the two tables item by item, so
/// drift fails CI instead of silently hiding a format from the picker.
pub const IMPORTABLE_EXTS: &[(&str, ImportKind)] = &[
    ("pdf", ImportKind { mime: "application/pdf", as_text: false }),
    ("doc", ImportKind { mime: "application/msword", as_text: false }),
    ("docx", ImportKind { mime: "application/vnd.openxmlformats-officedocument.wordprocessingml.document", as_text: false }),
    ("xls", ImportKind { mime: "application/vnd.ms-excel", as_text: false }),
    ("xlsx", ImportKind { mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", as_text: false }),
    ("ppt", ImportKind { mime: "application/vnd.ms-powerpoint", as_text: false }),
    ("pptx", ImportKind { mime: "application/vnd.openxmlformats-officedocument.presentationml.presentation", as_text: false }),
    ("csv", ImportKind { mime: "text/csv", as_text: false }),
    ("md", ImportKind { mime: "text/markdown", as_text: true }),
    ("markdown", ImportKind { mime: "text/markdown", as_text: true }),
    ("txt", ImportKind { mime: "text/plain", as_text: true }),
    ("png", ImportKind { mime: "image/png", as_text: false }),
    ("jpg", ImportKind { mime: "image/jpeg", as_text: false }),
    ("jpeg", ImportKind { mime: "image/jpeg", as_text: false }),
    ("gif", ImportKind { mime: "image/gif", as_text: false }),
    ("webp", ImportKind { mime: "image/webp", as_text: false }),
    ("svg", ImportKind { mime: "image/svg+xml", as_text: false }),
    ("bmp", ImportKind { mime: "image/bmp", as_text: false }),
    // Craft 原生设计文件（FigCraft / VectorCraft 的 Save）。字节原样保存、
    // 保留扩展名：文档库不认识内容，打开时按扩展名交回对应的 canvas app
    // （`filePreview.ts::NATIVE_CRAFT_EXTS`），所以 MIME 只能是不透明二进制 ——
    // 声明成 json 反而会让浏览器尝试渲染。
    ("figcraft", ImportKind { mime: "application/octet-stream", as_text: false }),
    ("vectorcraft", ImportKind { mime: "application/octet-stream", as_text: false }),
    ("drawcraft", ImportKind { mime: "application/octet-stream", as_text: false }),
    ("vctemplate", ImportKind { mime: "application/octet-stream", as_text: false }),
];

/// Look up an extension (case-insensitive, dot optional) in
/// [`IMPORTABLE_EXTS`].
pub fn import_kind(ext: &str) -> Option<&'static ImportKind> {
    let ext = ext.trim_start_matches('.').to_ascii_lowercase();
    IMPORTABLE_EXTS
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, kind)| kind)
}

// ── Directory metadata ────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DirMeta {
    pub dir_id: DirId,
    pub name: String,
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
    /// Creator of this dir (design §9). Display cache for tree responses —
    /// the canonical copy lives in the dir's own `library.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Explicit ACL (design §9). Same display-cache caveat as `creator`:
    /// `AclService` reads/writes the canonical copy on the dir's own index
    /// and patches this entry so trees stay fresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<Vec<Ace>>,
    /// Library icon reference — display cache, canonical copy on the dir's
    /// own `library.json`. Only top-level entries (a *library*) carry one;
    /// a nested directory leaves it `None`. See [`LibraryIndex::icon`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Library description — display cache, same scope as `icon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Platform role of this node ([`LibraryKind`]) — display cache, the
    /// canonical copy lives on the dir's own `library.json`. Lets the tree
    /// response answer "is this the user-docs library / a personal home?"
    /// without a per-child index read.
    #[serde(default, skip_serializing_if = "LibraryKind::is_standard")]
    pub kind: LibraryKind,
    /// Display label when it differs from the tree segment (`name`).
    ///
    /// A project directory is named by its `project_id` — that is what
    /// `path_of` renders and what `doc_refs` carry, so a retitled project
    /// must not move it — while a human wants to read the project's *title*.
    /// The client renders this field when present and keeps publishing `name`
    /// as the path. Display cache, same scope as `icon` / `description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

impl DirMeta {
    /// Build the parent-side entry for a directory (the `dirs[]` element).
    pub fn new(
        dir_id: DirId,
        name: String,
        updated_at: DateTime<Utc>,
        creator: Option<String>,
    ) -> Self {
        Self {
            dir_id,
            name,
            updated_at,
            deleted: false,
            creator,
            acl: None,
            icon: None,
            description: None,
            kind: LibraryKind::Standard,
            display_name: None,
        }
    }
}

// ── Import source ─────────────────────────────────────────────────────────

/// Records the provenance of an add-to-doc snapshot.
///
/// `instance_id` is the **runtime instance identity** (UUID, ADR-073) carried
/// over the `X-MCP-Actor` header by the Gateway catalog template
/// (`{instance_id}` substitution). It is the unique identifier for the
/// calling agent *instance* — not the package id (reverse-DNS), which can
/// legitimately appear in multiple installed instances.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportSource {
    pub instance_id: String,
    pub workspace_path: String,
}

// ── Update request model ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateRequest {
    pub request_id: RequestId,
    pub doc_id: DocId,
    pub path: String,
    pub base_version: u64,
    pub content: String,
    pub submitted_by: String,
    /// Calling execution session (`X-MCP-Session` at submit). Used to wake
    /// the proposer when the review lands — same role as
    /// `Task.source_session_id`. Absent on REST / pre-field records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    pub status: RequestStatus,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_note: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RequestStatus {
    Pending,
    Approved,
    Rejected,
    Expired,
}

// ── Composite service-layer return values ────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocRead {
    pub meta: DocMeta,
    pub content: String,
    pub path: String,
    /// Whether the calling actor has this document in their favorites.
    ///
    /// A read-time projection like `DocMeta::file_size_bytes`: the document
    /// service never sets it (it does not know the caller), the REST handler
    /// fills it from the favorites index of the actor's own directory. `false`
    /// when the caller has no favorites directory yet, which is also the
    /// correct answer.
    #[serde(default)]
    pub favorited: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TreeNode {
    pub dir_id: DirId,
    pub name: String,
    pub path: String,
    pub files: Vec<DocMeta>,
    pub dirs: Vec<DirMeta>,
    /// Platform role of the listed node itself — lets a caller branch on "this
    /// is a favorites directory" without a second index read. `Standard` (the
    /// absent value) for every ordinary directory.
    #[serde(default, skip_serializing_if = "LibraryKind::is_standard")]
    pub kind: LibraryKind,
    /// Total entry count behind a **windowed** listing, filled only by the
    /// favorites directory (page size × page count). `None` everywhere else:
    /// a normal listing returns the whole level, so there is nothing to count.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
}

// ── Trash (design §3.3 "30 天后清理") ───────────────────────────────────

/// One entry in `.trash/` — covers both soft-deleted documents and
/// directory deletions (per-directory meta is one entry; per-file entries
/// stay flat inside `.trash/{timestamp}_{name}.md`).
///
/// A `trash_id` is generated server-side and **independent** of the
/// original `doc_id` — when the doc is restored under a new directory we
/// mint a fresh `doc_id`, so the trash key must not collide with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashEntry {
    /// Unique id for this trash slot (`tr-` + 12 hex).
    pub trash_id: String,
    /// Original document id (None for directory-level entries).
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub doc_id: Option<String>,
    /// Parent directory the document was deleted from — the restore
    /// target. `None` for the root.
    pub original_dir_id: String,
    /// Document title (filename stem) at deletion time.
    pub original_name: String,
    /// Extension of an imported **file** at deletion time (`None` = a
    /// Markdown document). Restore re-creates it as a file entry with the
    /// same extension instead of a Markdown document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    /// Trash slot deletion timestamp (UTC).
    pub deleted_at: DateTime<Utc>,
    /// File size in bytes (`0` for directory entries).
    pub file_size_bytes: u64,
    /// Creator snapshot at deletion time — re-applied on restore so a
    /// private node does not silently lose its owner (and thus its manage
    /// gate) across a delete→restore round-trip (design §9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// Explicit-ACL snapshot at deletion time. `None` = the node was
    /// inheriting (restore re-creates it as inheriting); `Some(vec![])`
    /// = it was private. Re-applied onto the restored document so its
    /// visibility survives the round-trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acl: Option<Vec<Ace>>,
}

/// Trash-specific id prefix.
pub const TRASH_ID_PREFIX: &str = "tr-";

/// Generate a fresh trash id.
pub fn generate_trash_id() -> String {
    format!("{}{}", TRASH_ID_PREFIX, short_uuid())
}

// ── Search (design §4 `GET /api/search`) ────────────────────────────────

/// One hit in a keyword / vector search.
///
/// `score` is a coarse ranking: `title` match weights 10, each `content`
/// occurrence weights 1 (vector mode uses a scaled similarity). `snippet`
/// is the first content match with a little surrounding context (UTF-8
/// safe — we slice on char boundaries), or the matched chunk for vector.
#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub doc_id: String,
    pub name: String,
    /// Path relative to the library root (`项目A/PRD.md`).
    pub path: String,
    pub snippet: String,
    pub score: i32,
    /// 1-based line of the match inside the markdown body (content / vector).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// Verbatim matched line (content / vector), no terminator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_text: Option<String>,
    /// Which facet produced this hit: `title`, `content`, or `vector`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_kind: Option<String>,
}

// ── ID generators ────────────────────────────────────────────────────────

const SHORT_ID_LEN: usize = 12;

fn short_uuid() -> String {
    Uuid::new_v4().simple().to_string()[..SHORT_ID_LEN].to_string()
}

pub fn generate_doc_id() -> DocId {
    format!("{}{}", DOC_ID_PREFIX, short_uuid())
}

pub fn generate_dir_id() -> DirId {
    format!("{}{}", DIR_ID_PREFIX, short_uuid())
}

pub fn generate_request_id() -> RequestId {
    format!("{}{}", REQUEST_ID_PREFIX, short_uuid())
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed_now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-08-30T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn library_index_root_roundtrip() {
        let idx = LibraryIndex::root();
        let json = serde_json::to_string(&idx).unwrap();
        let back: LibraryIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(idx, back);
        assert_eq!(idx.dir_id, ROOT_DIR_ID);
        assert!(idx.parent.is_none());
        assert!(
            !json.contains("parent"),
            "parent=None should be skipped: {}",
            json
        );
    }

    #[test]
    fn library_metadata_roundtrips_and_is_optional() {
        let now = fixed_now();
        let mut idx = LibraryIndex {
            favorites: Vec::new(),
            dir_id: "dir-2001".into(),
            parent: Some(ROOT_DIR_ID.into()),
            files: vec![],
            dirs: vec![],
            schema_version: 1,
            creator: Some("u-alice".into()),
            acl: None,
            icon: Some("icon-07".into()),
            description: Some("工程文档".into()),
            kind: LibraryKind::Standard,
            display_name: Some("ACowork".into()),
        };
        let json = serde_json::to_string(&idx).unwrap();
        let back: LibraryIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(idx, back);
        assert!(json.contains("\"icon\":\"icon-07\""), "{json}");
        assert!(json.contains("\"display_name\":\"ACowork\""), "{json}");

        // Pre-library indexes (no icon/description/display_name keys) still
        // deserialize.
        idx.icon = None;
        idx.description = None;
        idx.display_name = None;
        let json = serde_json::to_string(&idx).unwrap();
        assert!(!json.contains("icon"), "None icon must be omitted: {json}");
        let back: LibraryIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(idx, back);

        let entry = DirMeta::new("dir-2001".into(), "研发".into(), now, Some("u-alice".into()));
        assert!(entry.icon.is_none() && entry.description.is_none());
    }

    #[test]
    fn library_index_full_matches_design_example() {
        let now = fixed_now();
        let idx = LibraryIndex {
            dir_id: "dir-2001".into(),
            parent: Some("root".into()),
            files: vec![DocMeta::new(
                "doc-1001".into(),
                "产品方案".into(),
                Some(ImportSource {
                    instance_id: "inst-2001-0000-0000-0000-aaaa".into(),
                    workspace_path: "notes/方案.md".into(),
                }),
                now,
            )],
            dirs: vec![DirMeta::new(
                "dir-2002".into(),
                "项目A".into(),
                now,
                None,
            )],
            schema_version: 1,
            creator: None,
            acl: None,
            icon: None,
            description: None,
            kind: LibraryKind::Standard,
            display_name: None,
            favorites: Vec::new(),
        };
        let json = serde_json::to_string(&idx).unwrap();
        let back: LibraryIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(idx, back);
        assert!(json.contains("\"dir_id\":\"dir-2001\""), "{}", json);
        assert!(json.contains("\"name\":\"产品方案\""), "{}", json);
        assert!(json.contains("\"version\":1"), "{}", json);
        assert!(
            json.contains("\"instance_id\":\"inst-2001-0000-0000-0000-aaaa\""),
            "{}",
            json
        );
        // ADR-073: `agent_id` field name is gone — the wire format now keys
        // on `instance_id` (UUID). A regression that re-introduces the old
        // field name must fail this assertion so the wire contract stays
        // consistent across doc server + desktop + any future consumer.
        assert!(
            !json.contains("\"agent_id\":"),
            "wire JSON must not contain legacy `agent_id` key: {json}"
        );
        assert!(
            json.contains("\"workspace_path\":\"notes/方案.md\""),
            "{}",
            json
        );
        assert!(
            json.contains("\"created_at\":\"2026-08-30T10:00:00Z\""),
            "{}",
            json
        );
    }

    #[test]
    fn doc_meta_skips_none_import() {
        let meta = DocMeta::new("doc-1001".into(), "无来源".into(), None, fixed_now());
        let json = serde_json::to_string(&meta).unwrap();
        assert!(
            !json.contains("import"),
            "None import must be omitted: {}",
            json
        );
        let back: DocMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(meta, back);
        assert!(back.import.is_none());
    }

    #[test]
    fn request_status_serde_lowercase_all_variants() {
        assert_eq!(
            serde_json::to_string(&RequestStatus::Pending).unwrap(),
            "\"pending\""
        );
        assert_eq!(
            serde_json::to_string(&RequestStatus::Approved).unwrap(),
            "\"approved\""
        );
        assert_eq!(
            serde_json::to_string(&RequestStatus::Rejected).unwrap(),
            "\"rejected\""
        );
        assert_eq!(
            serde_json::to_string(&RequestStatus::Expired).unwrap(),
            "\"expired\""
        );
        for s in ["pending", "approved", "rejected", "expired"] {
            let r: RequestStatus = serde_json::from_str(&format!("\"{}\"", s)).unwrap();
            assert_eq!(serde_json::to_string(&r).unwrap(), format!("\"{}\"", s));
        }
    }

    #[test]
    fn update_request_roundtrip_matches_design_example() {
        let req = UpdateRequest {
            request_id: "r-001".into(),
            doc_id: "doc-1001".into(),
            path: "项目A/PRD.md".into(),
            base_version: 4,
            content: "# 新版本".into(),
            submitted_by: "agent:com.example.agent".into(),
            source_session_id: None,
            status: RequestStatus::Pending,
            created_at: fixed_now(),
            reviewed_at: None,
            reviewed_by: None,
            review_note: None,
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: UpdateRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(req, back);
        assert!(json.contains("\"request_id\":\"r-001\""), "{}", json);
        assert!(json.contains("\"base_version\":4"), "{}", json);
        assert!(
            json.contains("\"submitted_by\":\"agent:com.example.agent\""),
            "{}",
            json
        );
        assert!(json.contains("\"status\":\"pending\""), "{}", json);
        assert!(!json.contains("source_session_id"), "{}", json);
        assert!(!json.contains("reviewed_at"), "{}", json);
        assert!(!json.contains("reviewed_by"), "{}", json);
        assert!(!json.contains("review_note"), "{}", json);
    }

    #[test]
    fn update_request_with_review_fields_roundtrip() {
        let reviewed = DateTime::parse_from_rfc3339("2026-08-31T09:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let req = UpdateRequest {
            request_id: "r-002".into(),
            doc_id: "doc-1002".into(),
            path: "doc-1002.md".into(),
            base_version: 1,
            content: "fixed".into(),
            submitted_by: "agent:a".into(),
            source_session_id: Some("sess-plan-1".into()),
            status: RequestStatus::Approved,
            created_at: fixed_now(),
            reviewed_at: Some(reviewed),
            reviewed_by: Some("human:alice".into()),
            review_note: Some("LGTM".into()),
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: UpdateRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(req, back);
        assert!(json.contains("\"reviewed_at\":\"2026-08-31T09:00:00Z\""));
        assert!(json.contains("\"reviewed_by\":\"human:alice\""));
        assert!(json.contains("\"review_note\":\"LGTM\""));
        assert!(json.contains("\"status\":\"approved\""));
        assert!(json.contains("\"source_session_id\":\"sess-plan-1\""));
    }

    #[test]
    fn id_generators_use_correct_prefix_and_length() {
        for _ in 0..16 {
            let doc = generate_doc_id();
            assert!(doc.starts_with(DOC_ID_PREFIX), "{}", doc);
            assert_eq!(doc.len(), DOC_ID_PREFIX.len() + SHORT_ID_LEN, "{}", doc);

            let dir = generate_dir_id();
            assert!(dir.starts_with(DIR_ID_PREFIX), "{}", dir);
            assert_eq!(dir.len(), DIR_ID_PREFIX.len() + SHORT_ID_LEN, "{}", dir);

            let req = generate_request_id();
            assert!(req.starts_with(REQUEST_ID_PREFIX), "{}", req);
            assert_eq!(
                req.len(),
                REQUEST_ID_PREFIX.len() + SHORT_ID_LEN,
                "{}",
                req
            );

            assert!(
                doc[DOC_ID_PREFIX.len()..]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{}",
                doc
            );
        }
    }

    #[test]
    fn doc_read_and_tree_node_roundtrip() {
        let now = fixed_now();
        let dr = DocRead {
            favorited: false,
            meta: DocMeta::new("doc-1".into(), "t".into(), None, now),
            content: "body".into(),
            path: "t.md".into(),
        };
        let json = serde_json::to_string(&dr).unwrap();
        assert_eq!(dr, serde_json::from_str::<DocRead>(&json).unwrap());

        let tn = TreeNode {
            dir_id: "dir-1".into(),
            name: "n".into(),
            path: "n".into(),
            files: vec![],
            dirs: vec![],
            ..Default::default()
        };
        let json = serde_json::to_string(&tn).unwrap();
        assert_eq!(tn, serde_json::from_str::<TreeNode>(&json).unwrap());
    }
}
