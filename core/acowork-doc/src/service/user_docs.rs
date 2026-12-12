//! `UserDocsService` — the platform-owned "Documents" and one personal home
//! per registered account.
//!
//! ## Why this is a business module and not a directory convention
//!
//! The tree already supports an arbitrary library per team, an ACL per node,
//! and libraries that are private to their owner. What it does **not** carry
//! is the platform's own promise: *every account has one personal directory,
//! and it is the only place a document app writes to by default.* That
//! promise is a policy — who owns the container, what each home's ACL is, who
//! may mint one, what happens when a home is missing — and policy belongs to
//! a business module that reuses the directory service and the ACL service
//! rather than to either of them.
//!
//! ## Shape (design: doc Documents)
//!
//! ```text
//! root
//! └── Documents                kind = UserDocs, acl = [] (admins only)
//!     ├── u-alice              kind = UserHome, acl = [u-alice: edit]
//!     └── u-bob                kind = UserHome, acl = [u-bob: edit]
//! ```
//!
//! - The container is **admin-only**: `acl = Some(vec![])` grants nothing, so
//!   `Allows` fails for every ordinary user and passes only for admins (role)
//!   — i.e. only an admin's root tree shows the `Documents` shelf.
//! - A home grants `edit` to its account and to nobody else. The user never
//!   needs `view` on the container: ACL checks are per node, and the ancestor
//!   chain is only used to *inherit*, never to gate a traversal.
//! - `creator` stays `None` on both levels. Under the existing ACL contract
//!   that means "only admins may manage it" (design §9) — the platform owns
//!   these nodes, not the account whose name is on the directory. It also
//!   keeps the account from re-sharing its own home through the permissions
//!   card.
//!
//! ## Provisioning is convergent, never a one-shot migration
//!
//! Nothing calls this at registration time: the Doc service does not know the
//! account roster, and duplicating it here would make two services disagree
//! about who exists. Instead
//!
//! - `GET /user-docs` resolves (and thereby creates) the caller's own home —
//!   a user's first visit is their provisioning; and
//! - the Desktop, which *does* hold the roster, asks for the rest in one
//!   idempotent call when an admin opens the doc root ([`UserDocsService::ensure_homes`]).
//!
//! Every step is a lookup-then-create keyed on a stable natural key (the
//! container's kind, a home's `kind + name`), so a crash between "create" and
//! "stamp the marker" self-heals on the next call instead of minting a second
//! directory. `kind + name` is safe as an identity because the directory
//! service refuses to rename, move, copy or delete a platform node.

use std::sync::Arc;

use crate::error::{DocError, Result};
use crate::path::validate_doc_name;
use crate::service::acl::{AclService, AclTarget, ActorCtx};
use crate::service::directory::{
    CreateDirectoryInput, DirectoryService, UpdateDirectoryMeta,
};
use crate::types::{AclRole, Ace, DirMeta, LibraryKind, ROOT_DIR_ID};

/// Stored name of the container library — the **path segment**, not the
/// display label. Identity is [`LibraryKind::UserDocs`]; the Desktop renders
/// the label from i18n (`kind → key`). `path_of()` publishes this ASCII
/// constant (`Documents/u-alice/…`).
pub const USER_DOCS_LIBRARY_NAME: &str = acowork_core::doc_layout::USER_DOC_ROOT;

/// Icon key for the container. Opaque to the Doc service (the Desktop owns
/// the glyph catalogue); a stable value here keeps every install looking the
/// same instead of depending on which client created it first.
pub const USER_DOCS_LIBRARY_ICON: &str = "icon-user";

/// Resolution of the user-docs area for one caller.
#[derive(Debug, Clone)]
pub struct UserDocsView {
    /// The container, present only when the caller may view it (admins). A
    /// regular user gets `None`: their root shows the synthesised
    /// "My Documents" entry, not the container that holds every home.
    pub library: Option<DirMeta>,
    /// The caller's own personal directory.
    pub home: Option<DirMeta>,
    /// Human path of `home` (`Documents/u-alice`) — the value a "copy path"
    /// action publishes, and the one an app stores when it binds a file.
    pub home_path: Option<String>,
}

/// One provisioned home.
#[derive(Debug, Clone)]
pub struct HomeEntry {
    pub user_id: String,
    pub dir: DirMeta,
    /// `true` when this call created it, `false` when it already existed.
    pub created: bool,
}

/// Business module over [`DirectoryService`] + [`AclService`].
pub struct UserDocsService {
    dirs: Arc<dyn DirectoryService>,
    acl: Arc<AclService>,
}

impl UserDocsService {
    pub fn new(dirs: Arc<dyn DirectoryService>, acl: Arc<AclService>) -> Self {
        Self { dirs, acl }
    }

    // ── Public surface ─────────────────────────────────────────────────

    /// Resolve the caller's view of the user-docs area, provisioning what is
    /// missing. `user_id = None` (local single-user mode: no account behind
    /// the request) answers an all-`None` view — the Desktop keeps its
    /// pre-account root in that mode instead of inventing an owner.
    pub async fn resolve(&self, actor: &ActorCtx) -> Result<UserDocsView> {
        let Some(user_id) = actor.id.as_deref().filter(|id| !id.is_empty()) else {
            return Ok(UserDocsView {
                library: None,
                home: None,
                home_path: None,
            });
        };
        if user_id == crate::service::acl::LOCAL_HUMAN_ACTOR {
            // `human` is the local-mode constant, not an account.
            return Ok(UserDocsView {
                library: None,
                home: None,
                home_path: None,
            });
        }
        let container = self.ensure_container().await?;
        let home = self.ensure_home_under(&container.dir_id, user_id).await?;
        let home_path = self.dirs.path_of(&home.dir.dir_id).await?;
        let library = match self
            .acl
            .check(actor, AclTarget::Dir(&container.dir_id), AclRole::View)
            .await
        {
            Ok(()) => Some(container),
            Err(DocError::AclDenied { .. }) => None,
            Err(e) => return Err(e),
        };
        Ok(UserDocsView {
            library,
            home: Some(home.dir),
            home_path: Some(home_path),
        })
    }

    /// Ensure one home per account id. Admin-only: minting a directory that
    /// another account will treat as "my documents" is an administrative act,
    /// and a self-service version would let any caller claim any user id.
    pub async fn ensure_homes(
        &self,
        actor: &ActorCtx,
        user_ids: &[String],
    ) -> Result<Vec<HomeEntry>> {
        if !actor.is_admin {
            return Err(DocError::Forbidden(Some(
                "only an administrator may provision user document directories".into(),
            )));
        }
        let container = self.ensure_container().await?;
        let mut out = Vec::with_capacity(user_ids.len());
        for user_id in user_ids {
            out.push(self.ensure_home_under(&container.dir_id, user_id).await?);
        }
        Ok(out)
    }

    // ── Provisioning steps ─────────────────────────────────────────────

    /// The container library: look it up by kind, else adopt a same-named
    /// library, else create it. Adopting by name is what makes the very first
    /// run after this feature shipped converge on an install where an
    /// administrator already created a `Documents` by hand.
    async fn ensure_container(&self) -> Result<DirMeta> {
        let root = self.dirs.list_tree(ROOT_DIR_ID).await?;
        if let Some(found) = root
            .dirs
            .iter()
            .find(|d| !d.deleted && d.kind == LibraryKind::UserDocs)
        {
            return Ok(found.clone());
        }
        if let Some(adopted) = root
            .dirs
            .iter()
            .find(|d| !d.deleted && d.name == USER_DOCS_LIBRARY_NAME)
        {
            return self.stamp_user_docs(adopted).await;
        }
        let created = self
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.to_string(),
                name: USER_DOCS_LIBRARY_NAME.to_string(),
                // `None`: the platform owns it. See the module docs — under
                // design §9 this is precisely "admins only may manage".
                creator: None,
                icon: Some(USER_DOCS_LIBRARY_ICON.to_string()),
                description: None,
            })
            .await
            .map_err(|e| match e {
                // Lost a race with a concurrent resolver: converge instead of
                // failing the caller.
                DocError::NameConflict(_) => e,
                other => other,
            })?;
        self.stamp_user_docs(&created).await
    }

    /// Marker + ACL for the container, applied in one place so a
    /// half-provisioned container cannot exist.
    async fn stamp_user_docs(&self, dir: &DirMeta) -> Result<DirMeta> {
        let mut meta = dir.clone();
        if meta.kind != LibraryKind::UserDocs {
            meta = match self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        kind: Some(LibraryKind::UserDocs),
                        ..Default::default()
                    },
                )
                .await
            {
                Ok(m) => m,
                // Same-name collision with a platform-role node of another
                // kind: refuse rather than silently take it over.
                Err(e) => return Err(e),
            };
        }
        if meta.acl.as_ref().is_none_or(|list| !list.is_empty()) {
            self.acl
                .write_system(AclTarget::Dir(&meta.dir_id), Some(vec![]))
                .await?;
            meta.acl = Some(vec![]);
        }
        Ok(meta)
    }

    /// One account's home, keyed on `kind = UserHome` + `name = user_id`.
    async fn ensure_home_under(&self, container_id: &str, user_id: &str) -> Result<HomeEntry> {
        validate_user_id(user_id)?;
        let tree = self.dirs.list_tree(container_id).await?;
        if let Some(found) = tree
            .dirs
            .iter()
            .find(|d| !d.deleted && d.kind == LibraryKind::UserHome && d.name == user_id)
        {
            return self.stamp_home(found, user_id, false).await;
        }
        // A plain directory already carrying the user's id: adopt it (an
        // admin may have organised the tree before this feature existed).
        if let Some(found) = tree.dirs.iter().find(|d| !d.deleted && d.name == user_id) {
            return self.stamp_home(found, user_id, false).await;
        }
        let created = self
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: container_id.to_string(),
                name: user_id.to_string(),
                creator: None,
                icon: None,
                description: None,
            })
            .await?;
        self.stamp_home(&created, user_id, true).await
    }

    async fn stamp_home(&self, dir: &DirMeta, user_id: &str, created: bool) -> Result<HomeEntry> {
        let mut meta = dir.clone();
        if meta.kind != LibraryKind::UserHome {
            meta = self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        kind: Some(LibraryKind::UserHome),
                        ..Default::default()
                    },
                )
                .await?;
            meta.kind = LibraryKind::UserHome;
        }
        let wanted = vec![Ace {
            principal: user_id.to_string(),
            role: AclRole::Edit,
        }];
        if meta.acl.as_ref() != Some(&wanted) {
            self.acl
                .write_system(AclTarget::Dir(&meta.dir_id), Some(wanted.clone()))
                .await?;
            meta.acl = Some(wanted);
        }
        Ok(HomeEntry {
            user_id: user_id.to_string(),
            dir: meta,
            created,
        })
    }
}

/// A directory name has to survive `path_of` rendering, and an account id
/// becomes a directory name verbatim — so the account id must already obey
/// the document-name rules (no separators, no leading dot, no reserved
/// names). Validating here turns an unusable id into a 400 at the boundary
/// instead of a half-created home.
fn validate_user_id(user_id: &str) -> Result<()> {
    validate_doc_name(user_id)?;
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

    struct Harness {
        _tmp: TempDir,
        svc: UserDocsService,
        dirs: Arc<LibraryDirectoryService>,
        acl: Arc<AclService>,
    }

    async fn setup() -> Harness {
        let tmp = TempDir::new().unwrap();
        let store = LibraryStore::new(tmp.path().to_path_buf());
        store.ensure_root().await.unwrap();
        let dirs = Arc::new(LibraryDirectoryService::new(store.clone()));
        let acl = Arc::new(AclService::new(store));
        let svc = UserDocsService::new(dirs.clone(), acl.clone());
        Harness {
            _tmp: tmp,
            svc,
            dirs,
            acl,
        }
    }

    #[tokio::test]
    async fn resolve_creates_container_and_home_once() {
        let h = setup().await;
        let alice = actor(Some("u-alice"), false);
        let first = h.svc.resolve(&alice).await.unwrap();
        assert_eq!(first.home_path.as_deref(), Some("Documents/u-alice"));
        let second = h.svc.resolve(&alice).await.unwrap();
        assert_eq!(
            first.home.as_ref().unwrap().dir_id,
            second.home.as_ref().unwrap().dir_id,
            "resolve is idempotent"
        );
        // Only one container, only one home.
        let root = h.dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(
            root.dirs
                .iter()
                .filter(|d| d.kind == LibraryKind::UserDocs)
                .count(),
            1
        );
        let container = root
            .dirs
            .iter()
            .find(|d| d.kind == LibraryKind::UserDocs)
            .unwrap();
        let inside = h.dirs.list_tree(&container.dir_id).await.unwrap();
        assert_eq!(inside.dirs.len(), 1);
    }

    #[tokio::test]
    async fn normal_user_sees_home_but_not_container() {
        let h = setup().await;
        let alice = actor(Some("u-alice"), false);
        let view = h.svc.resolve(&alice).await.unwrap();
        assert!(view.home.is_some());
        assert!(
            view.library.is_none(),
            "a regular user's root shows My Documents, not the container"
        );
    }

    #[tokio::test]
    async fn admin_sees_container_and_own_home() {
        let h = setup().await;
        let admin = actor(Some("u-admin"), true);
        let view = h.svc.resolve(&admin).await.unwrap();
        assert!(view.library.is_some());
        assert_eq!(view.home_path.as_deref(), Some("Documents/u-admin"));
    }

    #[tokio::test]
    async fn homes_are_isolated_from_other_users() {
        let h = setup().await;
        let alice = actor(Some("u-alice"), false);
        let bob = actor(Some("u-bob"), false);
        h.svc.resolve(&alice).await.unwrap();
        let bob_view = h.svc.resolve(&bob).await.unwrap();
        let alice_dir = h.dirs.read(&h.svc.resolve(&alice).await.unwrap().home.unwrap().dir_id)
            .await
            .unwrap();

        // Bob may not even see Alice's home.
        assert!(
            h.acl
                .check(
                    &bob,
                    AclTarget::Dir(&alice_dir.dir_id),
                    AclRole::View
                )
                .await
                .is_err()
        );
        // Alice may edit her own.
        assert!(
            h.acl
                .check(
                    &alice,
                    AclTarget::Dir(&alice_dir.dir_id),
                    AclRole::Edit
                )
                .await
                .is_ok()
        );
        // An admin bypasses (role), even with no ACE naming it.
        assert!(
            h.acl
                .check(
                    &actor(Some("u-admin"), true),
                    AclTarget::Dir(&alice_dir.dir_id),
                    AclRole::Edit
                )
                .await
                .is_ok()
        );
        // The two homes are distinct directories.
        assert_ne!(
            alice_dir.dir_id,
            bob_view.home.as_ref().unwrap().dir_id
        );
    }

    #[tokio::test]
    async fn ensure_homes_is_admin_only_and_idempotent() {
        let h = setup().await;
        let admin = actor(Some("u-admin"), true);
        let ids = vec!["u-alice".to_string(), "u-bob".to_string()];
        let first = h.svc.ensure_homes(&admin, &ids).await.unwrap();
        assert_eq!(first.len(), 2);
        assert!(first.iter().all(|e| e.created));
        let second = h.svc.ensure_homes(&admin, &ids).await.unwrap();
        assert!(second.iter().all(|e| !e.created));
        assert_eq!(first[0].dir.dir_id, second[0].dir.dir_id);

        assert!(
            h.svc
                .ensure_homes(&actor(Some("u-alice"), false), &ids)
                .await
                .is_err(),
            "a plain user may not mint directories for other accounts"
        );
    }

    #[tokio::test]
    async fn anonymous_actor_gets_no_area() {
        let h = setup().await;
        let view = h.svc.resolve(&actor(None, false)).await.unwrap();
        assert!(view.home.is_none() && view.library.is_none());
        let human = h.svc.resolve(&actor(Some("human"), false)).await.unwrap();
        assert!(human.home.is_none(), "local mode invents no owner");
        // Nothing was materialised for them.
        let root = h.dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert!(root.dirs.is_empty());
    }

    #[tokio::test]
    async fn pre_existing_same_named_library_is_adopted() {
        let h = setup().await;
        let manual = h
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: ROOT_DIR_ID.into(),
                name: USER_DOCS_LIBRARY_NAME.into(),
                creator: Some("u-admin".into()),
                icon: None,
                description: None,
            })
            .await
            .unwrap();
        let view = h.svc.resolve(&actor(Some("u-admin"), true)).await.unwrap();
        assert_eq!(view.library.unwrap().dir_id, manual.dir_id);
        let root = h.dirs.list_tree(ROOT_DIR_ID).await.unwrap();
        assert_eq!(root.dirs.len(), 1, "adoption must not create a second one");
    }

    #[tokio::test]
    async fn invalid_user_id_is_rejected() {
        let h = setup().await;
        let err = h
            .svc
            .ensure_homes(&actor(Some("u-admin"), true), &["../escape".to_string()])
            .await;
        assert!(err.is_err());
    }
}