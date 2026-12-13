//! `WorkflowDocsService` — the platform-owned `Workflows` library and one
//! directory per workflow, provisioned from PM's workflow writes.
//!
//! ## Shape
//!
//! ```text
//! root
//! └── Workflows                  kind = WorkflowDocs, acl = []  (Edit: admin;
//!     ├── w-d3e1a502              kind = WorkflowDir,   acl = [成员: edit]
//!     └── w-a61cafdf              kind = WorkflowDir,   acl = [成员: edit]
//! ```
//!
//! Peer of [`crate::service::project_docs`]:
//!
//! - the container keeps `acl = Some(vec![])` so **Edit/manage stay admin-only**,
//!   but [`AclService`] opens **View** for every authenticated caller
//!   (`LibraryKind::is_shared_shelf`) — members see the `Workflows` shelf and
//!   nest under it instead of having titles flattened onto the doc root;
//! - a workflow directory grants `edit` to every principal PM reports for the
//!   workflow (owner ∪ members — the owner is folded in by the caller, so an
//!   ownership transfer converges here too), and to nobody else;
//! - `creator` stays `None` on both levels: these nodes are the platform's,
//!   so only an admin may manage their permissions — a member cannot re-share
//!   a workflow's deliverables behind the roster PM owns.
//!
//! `resolve` therefore returns `library` for any caller that may View the
//! shelf (everyone authenticated), and `workflows` still filters to the
//! directories that caller may View.
//!
//! ## Provisioning is convergent
//!
//! PM is the source of truth for workflow identity and the roster; this module
//! only materialises it. Every entry point is a lookup-then-create keyed on
//! `kind` (container) or `kind + name` (workflow directory), so a replay —
//! PM's startup backfill, a retry after a Gateway hiccup, a rename — converges
//! instead of minting a second directory. Adoption by name is what lets an
//! install where an agent already created `Workflows/p-…` (the pre-feature
//! convention) keep its documents: the directory is stamped, its ACL replaced
//! with the workflow's current roster.
//!
//! ## What this module does NOT own
//!
//! Deleting or archiving a workflow leaves the directory alone. Documents are
//! deliverables; a deleted project must not take its artifacts with it.

use std::sync::Arc;

use crate::error::{DocError, Result};
use crate::path::validate_doc_name;
use crate::service::acl::{AclService, AclTarget, ActorCtx};
use crate::service::directory::{CreateDirectoryInput, DirectoryService, UpdateDirectoryMeta};
use crate::types::{Ace, AclRole, DirMeta, LibraryKind, ROOT_DIR_ID};

/// Stored name of the container library — the value `path_of` renders, so it
/// is the human name a "copy path" publishes (`Workflows/w-d3e1a502/PRD.md`),
/// and it must match the documented convention
/// ([`acowork_core::doc_layout::WORKFLOW_DOC_ROOT`]) that PM and the agent
/// prompts already speak.
pub const WORKFLOW_DOCS_LIBRARY_NAME: &str = acowork_core::doc_layout::WORKFLOW_DOC_ROOT;

/// Icon key for the container (opaque to the Doc service — the Desktop owns
/// the glyph catalogue; a stable value keeps every install identical).
pub const WORKFLOW_DOCS_LIBRARY_ICON: &str = "layers";

/// One workflow's converged directory.
#[derive(Debug, Clone)]
pub struct WorkflowEntry {
    pub workflow_id: String,
    pub dir: DirMeta,
    /// Human path (`Workflows/w-d3e1a502`) — what "copy path" publishes. The
    /// caller's UI label may be the workflow title; this stays the truth.
    pub path: String,
    /// `true` when this call created the directory.
    pub created: bool,
}

/// What one PM push reports about a workflow. Mirrors
/// `acowork_pm`'s roster push; the Doc service never invents members.
#[derive(Debug, Clone)]
pub struct WorkflowSpec {
    pub workflow_id: String,
    /// The workflow's **title**, shown to humans instead of the id. Stored as
    /// [`DirMeta::display_name`]; the directory keeps the `workflow_id` as its
    /// name, because the name is the path (`Workflows/w-d3e1a502`) and a retitle
    /// must not break paths already written into `doc_refs`.
    pub title: Option<String>,
    /// Principals that get `edit` — owner ∪ members, as PM resolved them.
    /// Both faces (human account id, agent instance id) are opaque strings
    /// here, the same contract the ACL layer already has.
    pub members: Vec<String>,
}

/// Resolution of the workflow-docs area for one caller.
#[derive(Debug, Clone)]
pub struct WorkflowDocsView {
    /// The `Workflows` shelf — present for every authenticated caller (View
    /// is opened on shared shelves; Edit stays admin-only via empty ACL).
    pub library: Option<DirMeta>,
    /// Workflow directories this caller may `view`, in tree order. A regular
    /// member sees only their own workflows; that is the whole point of the
    /// per-workflow ACL.
    pub workflows: Vec<WorkflowEntry>,
}

/// Business module over [`DirectoryService`] + [`AclService`].
pub struct WorkflowDocsService {
    dirs: Arc<dyn DirectoryService>,
    acl: Arc<AclService>,
}

impl WorkflowDocsService {
    pub fn new(dirs: Arc<dyn DirectoryService>, acl: Arc<AclService>) -> Self {
        Self { dirs, acl }
    }

    // ── Public surface ─────────────────────────────────────────────────

    /// Converge the directories for a batch of workflows (PM's push).
    ///
    /// An **identified non-admin** caller is refused: the roster is PM's fact,
    /// so minting `Workflows/<workflow_id>` with a roster of one's choosing would
    /// be a self-grant. PM reaches here through the Gateway as the trusted
    /// local actor (`ActorCtx::enforce` is `false` for it), which is the same
    /// gate every write path already applies — `/user-docs/homes` differs only
    /// in demanding an admin *plus* a real identity.
    ///
    /// Each entry is independent: one bad `workflow_id` fails its own item, not
    /// the batch, so a single malformed id cannot block a whole backfill.
    pub async fn sync(&self, actor: &ActorCtx, specs: &[WorkflowSpec]) -> Result<Vec<WorkflowEntry>> {
        if actor.enforce() && !actor.is_admin {
            return Err(DocError::Forbidden(Some(
                "only the PM service or an administrator may provision workflow directories".into(),
            )));
        }
        let container = self.ensure_container().await?;
        let mut out = Vec::with_capacity(specs.len());
        for spec in specs {
            out.push(self.ensure_workflow_under(&container.dir_id, spec).await?);
        }
        Ok(out)
    }

    /// The caller's view of the workflow-docs area, provisioning the container
    /// on the way (a first visit must not depend on PM having pushed yet).
    pub async fn resolve(&self, actor: &ActorCtx) -> Result<WorkflowDocsView> {
        let container = self.ensure_container().await?;
        let path = self.dirs.path_of(&container.dir_id).await?;
        let tree = self.dirs.list_tree(&container.dir_id).await?;
        let mut workflows = Vec::new();
        for child in tree.dirs.iter().filter(|d| !d.deleted) {
            // Per-node check, not `filter_tree`: the list is flat and a
            // denied directory is skipped rather than hidden in a subtree.
            if self
                .acl
                .check(actor, AclTarget::Dir(&child.dir_id), AclRole::View)
                .await
                .is_err()
            {
                continue;
            }
            let workflow_id = child.name.clone();
            workflows.push(WorkflowEntry {
                path: format!("{path}/{workflow_id}"),
                workflow_id,
                dir: child.clone(),
                created: false,
            });
        }
        let library = match self
            .acl
            .check(actor, AclTarget::Dir(&container.dir_id), AclRole::View)
            .await
        {
            Ok(()) => Some(container),
            Err(DocError::AclDenied { .. }) => None,
            Err(e) => return Err(e),
        };
        Ok(WorkflowDocsView { library, workflows })
    }

    // ── Provisioning steps ─────────────────────────────────────────────

    /// The container library: look it up by kind, else adopt a same-named
    /// library, else create it. Adoption by name converges an install where a
    /// human already created `Workflows` by hand.
    async fn ensure_container(&self) -> Result<DirMeta> {
        let root = self.dirs.list_tree(ROOT_DIR_ID).await?;
        if let Some(found) = root
            .dirs
            .iter()
            .find(|d| !d.deleted && d.kind == LibraryKind::WorkflowDocs)
        {
            return Ok(found.clone());
        }
        if let Some(adopted) = root
            .dirs
            .iter()
            .find(|d| !d.deleted && d.name == WORKFLOW_DOCS_LIBRARY_NAME)
        {
            return self.stamp_container(adopted).await;
        }
        let created = self
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.to_string(),
                name: WORKFLOW_DOCS_LIBRARY_NAME.to_string(),
                // `None`: the platform owns it (only admins may manage).
                creator: None,
                icon: Some(WORKFLOW_DOCS_LIBRARY_ICON.to_string()),
                description: None,
            })
            .await?;
        self.stamp_container(&created).await
    }

    /// Marker + ACL for the container, applied in one place so a
    /// half-provisioned container cannot exist.
    async fn stamp_container(&self, dir: &DirMeta) -> Result<DirMeta> {
        let mut meta = dir.clone();
        if meta.kind != LibraryKind::WorkflowDocs {
            meta = self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        kind: Some(LibraryKind::WorkflowDocs),
                        ..Default::default()
                    },
                )
                .await?;
            meta.kind = LibraryKind::WorkflowDocs;
        }
        if meta.acl.as_ref().is_none_or(|list| !list.is_empty()) {
            self.acl
                .write_system(AclTarget::Dir(&meta.dir_id), Some(vec![]))
                .await?;
            meta.acl = Some(vec![]);
        }
        Ok(meta)
    }

    /// One workflow's directory, keyed on `kind = WorkflowDir` + `name =
    /// workflow_id`.
    async fn ensure_workflow_under(
        &self,
        container_id: &str,
        spec: &WorkflowSpec,
    ) -> Result<WorkflowEntry> {
        validate_workflow_id(&spec.workflow_id)?;
        let tree = self.dirs.list_tree(container_id).await?;
        let existing = tree.dirs.iter().find(|d| {
            !d.deleted
                && d.name == spec.workflow_id
                && (d.kind == LibraryKind::WorkflowDir || d.kind == LibraryKind::Standard)
        });
        let (dir, created) = match existing {
            Some(found) => (found.clone(), false),
            None => (
                self.dirs
                    .create(CreateDirectoryInput {
                        parent_dir_id: container_id.to_string(),
                        name: spec.workflow_id.clone(),
                        creator: None,
                        icon: None,
                        description: None,
                    })
                    .await?,
                true,
            ),
        };
        let meta = self.stamp_workflow(&dir, spec).await?;
        let path = self.dirs.path_of(&meta.dir_id).await?;
        Ok(WorkflowEntry {
            workflow_id: spec.workflow_id.clone(),
            dir: meta,
            path,
            created,
        })
    }

    /// Marker + label + ACL for one workflow directory. The ACL is
    /// **replaced**, not merged: PM's current roster is the truth, so a
    /// removed member loses access on the next push and an added one gains it.
    async fn stamp_workflow(&self, dir: &DirMeta, spec: &WorkflowSpec) -> Result<DirMeta> {
        let mut meta = dir.clone();
        // The title is the human label; it is stamped before `kind` so a
        // retitle of an already-provisioned directory still lands (the marker
        // branch below is skipped once the node is `WorkflowDir`).
        if let Some(title) = spec
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            && meta.display_name.as_deref() != Some(title)
        {
            meta = self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        display_name: Some(Some(title.to_string())),
                        ..Default::default()
                    },
                )
                .await?;
            meta.display_name = Some(title.to_string());
        }
        if meta.kind != LibraryKind::WorkflowDir {
            meta = self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        kind: Some(LibraryKind::WorkflowDir),
                        ..Default::default()
                    },
                )
                .await?;
            meta.kind = LibraryKind::WorkflowDir;
        }
        let wanted = roster_acl(&spec.members);
        if meta.acl.as_ref() != Some(&wanted) {
            self.acl
                .write_system(AclTarget::Dir(&meta.dir_id), Some(wanted.clone()))
                .await?;
            meta.acl = Some(wanted);
        }
        Ok(meta)
    }
}

/// `edit` for every principal, sorted + deduped so two equivalent rosters
/// produce the same `Vec` (the `!=` check above is what keeps a repeated push
/// from rewriting an identical ACL and bumping `updated_at` forever).
fn roster_acl(members: &[String]) -> Vec<Ace> {
    let mut principals: Vec<&String> = members.iter().filter(|m| !m.is_empty()).collect();
    principals.sort();
    principals.dedup();
    principals
        .into_iter()
        .map(|principal| Ace {
            principal: principal.clone(),
            role: AclRole::Edit,
        })
        .collect()
}

/// A workflow id becomes a directory name verbatim, so it must already obey
/// the document-name rules (no separators, no leading dot, no reserved
/// names). Validating at the boundary turns an unusable id into a 400
/// instead of a half-created directory.
fn validate_workflow_id(workflow_id: &str) -> Result<()> {
    validate_doc_name(workflow_id)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::directory_impl::LibraryDirectoryService;
    use crate::store::library::LibraryStore;
    use tempfile::TempDir;

    fn actor(id: Option<&str>, admin: bool) -> ActorCtx {
        ActorCtx {
            id: id.map(str::to_string),
            is_admin: admin,
        }
    }

    /// The actor PM's push arrives as: the Gateway forwards its internal
    /// service under the trusted local identity, never as a user.
    fn svc() -> ActorCtx {
        actor(Some(crate::service::acl::LOCAL_HUMAN_ACTOR), false)
    }

    fn spec(workflow_id: &str, members: &[&str]) -> WorkflowSpec {
        WorkflowSpec {
            workflow_id: workflow_id.to_string(),
            title: Some("ACowork".into()),
            members: members.iter().map(|m| m.to_string()).collect(),
        }
    }

    struct Harness {
        _tmp: TempDir,
        svc: WorkflowDocsService,
        dirs: Arc<LibraryDirectoryService>,
        acl: Arc<AclService>,
    }

    async fn setup() -> Harness {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let dirs = Arc::new(LibraryDirectoryService::new(store.clone()));
        let acl = Arc::new(AclService::new(store));
        let svc = WorkflowDocsService::new(dirs.clone(), acl.clone());
        Harness {
            _tmp: tmp,
            svc,
            dirs,
            acl,
        }
    }

    #[tokio::test]
    async fn sync_creates_container_and_project_dir_once() {
        let h = setup().await;
        let first = h
            .svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice"])])
            .await
            .unwrap();
        assert_eq!(first[0].path, "Workflows/w-d3e1a502");
        let second = h
            .svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice"])])
            .await
            .unwrap();
        assert_eq!(
            first[0].dir.dir_id, second[0].dir.dir_id,
            "sync is idempotent"
        );
        assert!(!second[0].created);

        let root = h.dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(
            root.dirs
                .iter()
                .filter(|d| d.kind == LibraryKind::WorkflowDocs)
                .count(),
            1
        );
        let container = root
            .dirs
            .iter()
            .find(|d| d.kind == LibraryKind::WorkflowDocs)
            .unwrap();
        let inside = h.dirs.list_tree(&container.dir_id).await.unwrap();
        assert_eq!(inside.dirs.len(), 1, "one project, one directory");
        assert_eq!(inside.dirs[0].kind, LibraryKind::WorkflowDir);
    }

    #[tokio::test]
    async fn members_see_the_shelf_but_only_their_own_workflows() {
        let h = setup().await;
        h.svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice"])])
            .await
            .unwrap();

        let alice = h.svc.resolve(&actor(Some("u-alice"), false)).await.unwrap();
        assert!(
            alice.library.is_some(),
            "shared shelves are View-open so members nest under Workflows"
        );
        assert_eq!(alice.workflows.len(), 1, "a member sees their own workflow");
        assert_eq!(alice.workflows[0].path, "Workflows/w-d3e1a502");
        assert!(
            h.acl
                .check(
                    &actor(Some("u-alice"), false),
                    AclTarget::Dir(&alice.library.as_ref().unwrap().dir_id),
                    AclRole::Edit
                )
                .await
                .is_err(),
            "members must not mint siblings under Workflows"
        );

        let bob = h.svc.resolve(&actor(Some("u-bob"), false)).await.unwrap();
        assert!(bob.library.is_some(), "non-members still see the empty shelf");
        assert!(bob.workflows.is_empty(), "a non-member sees no workflow dirs");

        let admin = h.svc.resolve(&actor(Some("u-admin"), true)).await.unwrap();
        assert!(admin.library.is_some());
        assert_eq!(admin.workflows.len(), 1, "admins see every workflow");
    }

    #[tokio::test]
    async fn roster_converges_on_every_push() {
        let h = setup().await;
        let entry = h
            .svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice", "u-bob"])])
            .await
            .unwrap();
        let mut roles = entry[0].dir.acl.clone().unwrap();
        roles.sort_by(|a, b| a.principal.cmp(&b.principal));
        assert_eq!(
            roles,
            vec![
                Ace {
                    principal: "u-alice".into(),
                    role: AclRole::Edit
                },
                Ace {
                    principal: "u-bob".into(),
                    role: AclRole::Edit
                },
            ]
        );

        // Bob leaves: the next push must revoke, not merge.
        let after = h
            .svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice"])])
            .await
            .unwrap();
        assert_eq!(
            after[0].dir.acl.as_ref().unwrap().len(),
            1,
            "a removed member loses access"
        );
        assert!(
            h.acl
                .check(
                    &actor(Some("u-bob"), false),
                    AclTarget::Dir(&after[0].dir.dir_id),
                    AclRole::View
                )
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn pre_existing_same_named_directories_are_adopted() {
        let h = setup().await;
        // The pre-feature convention: an agent created Workflows/p-… by hand.
        let container = h
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: WORKFLOW_DOCS_LIBRARY_NAME.into(),
                creator: Some("u-admin".into()),
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let legacy = h
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: container.dir_id.clone(),
                name: "w-d3e1a502".into(),
                creator: Some("agent-1".into()),
                icon: None,
                description: None,
            })
            .await
            .unwrap();

        let entry = h
            .svc
            .sync(&svc(), &[spec("w-d3e1a502", &["u-alice"])])
            .await
            .unwrap();
        assert_eq!(
            entry[0].dir.dir_id, legacy.dir_id,
            "adopted, not duplicated"
        );
        assert_eq!(
            entry[0].dir.kind,
            LibraryKind::WorkflowDir,
            "adoption stamps the platform marker"
        );
        let root = h.dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(root.dirs.len(), 1, "no second container");
        assert_eq!(root.dirs[0].kind, LibraryKind::WorkflowDocs);
    }

    #[tokio::test]
    async fn title_becomes_the_display_label_without_touching_the_path() {
        let h = setup().await;
        let first = h.svc.sync(&svc(), &[spec("w-d3e1a502", &[])]).await.unwrap();
        assert_eq!(first[0].dir.display_name.as_deref(), Some("ACowork"));
        assert_eq!(
            first[0].path, "Workflows/w-d3e1a502",
            "the label never reaches the path"
        );

        // Rename: the very next push relabels, the path is unchanged.
        let renamed = h
            .svc
            .sync(
                &svc(),
                &[WorkflowSpec {
                    workflow_id: "w-d3e1a502".into(),
                    title: Some("ACowork 2".into()),
                    members: vec![],
                }],
            )
            .await
            .unwrap();
        assert_eq!(renamed[0].dir.display_name.as_deref(), Some("ACowork 2"));
        assert_eq!(renamed[0].path, "Workflows/w-d3e1a502");
    }

    /// The push is PM's (or an admin's) alone: a caller the Gateway
    /// identified as a user must not be able to name its own roster.
    #[tokio::test]
    async fn an_identified_non_admin_cannot_push_a_roster() {
        let h = setup().await;
        let refusal = h
            .svc
            .sync(
                &actor(Some("u-mallory"), false),
                &[spec("w-d3e1a502", &["u-mallory"])],
            )
            .await
            .unwrap_err();
        assert!(matches!(refusal, DocError::Forbidden(_)), "{refusal:?}");
        // Nothing was minted — the refusal happens before provisioning.
        assert!(
            h.svc
                .resolve(&actor(None, true))
                .await
                .unwrap()
                .workflows
                .is_empty()
        );
    }

    #[tokio::test]
    async fn invalid_workflow_id_is_rejected() {
        let h = setup().await;
        assert!(h.svc.sync(&svc(), &[spec("../escape", &[])]).await.is_err());
    }

    #[tokio::test]
    async fn empty_roster_keeps_the_directory_private() {
        let h = setup().await;
        let entry = h.svc.sync(&svc(), &[spec("w-d3e1a502", &[])]).await.unwrap();
        let mut probe = actor(Some("u-alice"), false);
        probe.is_admin = false;
        assert!(
            h.acl
                .check(&probe, AclTarget::Dir(&entry[0].dir.dir_id), AclRole::View)
                .await
                .is_err(),
            "an empty roster grants nobody (admins still pass by role)"
        );
    }
}
