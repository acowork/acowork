//! Service layer — business logic abstracted behind traits (ADR-040 style).
//!
//! Layering:
//! - `document.rs` — `DocumentService` trait: read, create, update (with
//!   version concurrency), rename, move, delete. The single audit point
//!   for version-number semantics (design §4 PUT / §5.4).
//! - `document_impl.rs` — concrete implementation that owns a `LibraryStore`
//!   and a clock (`Fn() -> DateTime<Utc>`) for testability.
//! - `directory.rs` / `directory_impl.rs` — `DirectoryService` for
//!   create / list / rename / move / copy / delete on directory nodes.
//! - `copy.rs` — the two pieces a "复制到…" needs from *both* services: a
//!   free `"X 副本"` name, and the recursive folder copy.
//! - `acl.rs` — `AclService`: node-level view/edit permissions with
//!   closest-ancestor inheritance and creator/admin management (design §9).
//! - `policy.rs` — `WritePolicy`: the single, orthogonal governance decision
//!   (`Apply` vs `pending_review`) for every content write, plus the ownership
//!   gate for structural operations. Keeps governance out of the operation
//!   names (see the module docs for why).
//! - `request.rs` / `request_impl.rs` — `RequestService` PR-style review
//!   flow: submit (base_version check), list, approve (merge + version+1),
//!   reject, TTL expiry (design §5).
//! - `trash.rs` / `trash_impl.rs` — `TrashService` recycle-bin listing,
//!   restore, and 30-day lazy purge.
//! - `search.rs` / `search_impl.rs` — `SearchService` cross-directory
//!   keyword scan (no global index, design §3).
//! - `user_docs.rs` — `UserDocsService`: the platform-owned `Documents` and
//!   one personal home per account (ACL + convergent provisioning on top of
//!   the directory and ACL services).
//! - `project_docs.rs` — `ProjectDocsService`: the same two-level policy for
//!   projects (`Projects/<project_id>`), driven by PM's roster push.
//! - `workflow_docs.rs` — `WorkflowDocsService`: peer of project-docs for
//!   workflows (`Workflows/<workflow_id>`).
//! - `path_renderer.rs` — `DocPathRenderer`: the single translation from the
//!   store's `{dir_id}/{file_name}` layout to the human path (`研发/纪要.md`)
//!   that REST / MCP / refs all publish.
//!
//! API-layer modules in `crate::api::*` depend on these traits only — never
//! on `crate::store::*` or `crate::types` directly. This lets the on-the-
//! wire schema evolve independently of the on-disk schema, and keeps
//! version / lock semantics in one auditable place.

pub mod acl;
pub mod copy;
pub mod directory;
pub mod directory_impl;
pub mod doc_locks;
pub mod embed_target;
pub mod document;
pub mod document_impl;
pub mod favorites;
pub mod grep;
pub mod path_renderer;
pub mod policy;
pub mod project_docs;
pub mod workflow_docs;
pub mod request;
pub mod request_impl;
pub mod chunk;
pub mod search;
pub mod search_impl;
pub mod vector_index;
pub mod trash;
pub mod trash_impl;
pub mod user_docs;

pub use acl::{AclService, AclTarget, ActorCtx, Effective, LOCAL_HUMAN_ACTOR, PermissionsView};
pub use directory::{CreateDirectoryInput, DirectoryService};
pub use directory_impl::LibraryDirectoryService;
pub use doc_locks::DocLocks;
pub use grep::{GrepError, GrepHit, GrepOutcome, GrepQuery};
pub use document::{
    AppendDocumentInput, CreateDocumentInput, DocumentEdit, DocumentService, EditDocumentInput,
    EditOutcome, EditPreview, UpdateDocumentInput,
};
pub use document_impl::LibraryDocumentService;
pub use favorites::FavoritesService;
pub use path_renderer::DocPathRenderer;
pub use policy::{OwnerGate, WriteGate, gate_owner, gate_write};
pub use project_docs::{ProjectDocsService, ProjectDocsView, ProjectEntry, ProjectSpec};
pub use workflow_docs::{WorkflowDocsService, WorkflowDocsView, WorkflowEntry, WorkflowSpec};
pub use request::{ApproveOutcome, RequestService, SubmitRequestInput};
pub use request_impl::LibraryRequestService;
pub use chunk::{chunk_markdown, BodyChunk, CHUNK_OVERLAP_CHARS, MAX_CHUNK_CHARS};
pub use search::{SearchMode, SearchQuery, SearchService};
pub use search_impl::LibrarySearchService;
pub use embed_target::{EmbedTarget, EmbedTargetResolver};
pub use vector_index::{library_id_for_dir, VectorIndex, VectorIndexStatus};
pub use trash::TrashService;
pub use trash_impl::LibraryTrashService;
pub use user_docs::{HomeEntry, UserDocsService, UserDocsView};
