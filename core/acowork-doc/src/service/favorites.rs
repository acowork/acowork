//! `FavoritesService` — one account's favorites index: **links, never copies**.
//!
//! ## Shape
//!
//! ```text
//! Documents/u-alice/Favorites        kind = UserFavorites, acl = [u-alice: edit]
//! └── library.json                   { "favorites": [ {doc_id, dir_id, added_at} ] }
//!     (no .md files — the directory is virtual)
//! ```
//!
//! The directory is real because the tree already knows how to be a directory:
//! `refuse_platform_node` refuses rename / move / copy / delete for it, `path_of`
//! renders `Documents/u-alice/Favorites`, `/tree` lists it. The **contents** are
//! virtual: `FavoritesService::page` synthesizes them from the index, so a
//! favorite never occupies a second copy of anything.
//!
//! ## Why an index and not a `files[]` entry
//!
//! Startup reconciliation (`store::tree::reconcile_on_startup`) marks any
//! `files[]` entry whose file is missing as `deleted`. A link has no file, so
//! storing favorites there would silently destroy them on the next restart.
//!
//! ## Why `doc_id` is enough to be a "link"
//!
//! `DocumentService::move_doc` keeps the `doc_id` across rename and move, so a
//! favorite follows its document. It dangles only when the document is deleted
//! (soft-delete keeps the id, but a restore mints a new one) — a link to a
//! document that no longer exists under that id is dead, and dead links are
//! dropped: on the page that encounters them, or at add-time when the index is
//! full. Permission loss is *not* death — the link is kept and simply not shown.
//!
//! ## Cost (the reason this is not a scan)
//!
//! - `set`: one locate (the View gate needs the document's effective ACL, which
//!   `locate` already walked for) + one index read/write. No tree scan on
//!   remove, no scan at all on the hot path for a document that still sits where
//!   it was favorited.
//! - `page`: one index read + one `library.json` read per **distinct** directory
//!   in the window (memoized inside the request), and only if a pointer went
//!   stale does it fall back to a single batched `locate_docs` walk.
//! - `is_favorited`: one index read.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;

use crate::error::{DocError, Result};
use crate::service::acl::{AclService, AclTarget, ActorCtx, file_visible};
use crate::service::directory::{CreateDirectoryInput, DirectoryService, UpdateDirectoryMeta};
use crate::service::doc_locks::DocLocks;
use crate::service::path_renderer::DocPathRenderer;
use crate::service::user_docs::UserDocsService;
use crate::store::library::LibraryStore;
use crate::types::{
    AclRole, Ace, DirId, DirMeta, DocId, DocMeta, FavoriteLink, LibraryKind, LibraryIndex};

/// Path segment of the favorites directory
/// (`Documents/u-alice/Favorites`). Identity is [`LibraryKind::UserFavorites`];
/// the label in the sidebar is frontend i18n.
pub const FAVORITES_DIR_NAME: &str = acowork_core::doc_layout::FAVORITES_DIR_NAME;

/// Stored-entry ceiling per account.
///
/// Judged on the **stored** length, not on how many currently resolve: counting
/// the visible ones would mean resolving all of them, i.e. the full sweep this
/// whole design exists to avoid. Dead links therefore cannot wedge a full index
/// — hitting the ceiling prunes them and retries once.
pub const MAX_FAVORITES: usize = 500;

/// Default page size for the favorites listing.
pub const DEFAULT_PAGE: usize = 20;

/// Hard page-size ceiling (a caller asking for more gets this instead).
pub const MAX_PAGE: usize = 100;

/// One page of a favorites directory.
#[derive(Debug, Clone)]
pub struct FavoritesPage {
    /// Resolved entries, in stored order (`added_at` descending), links that
    /// were dropped (dead) or hidden (not viewable) removed.
    pub files: Vec<DocMeta>,
    /// Remaining stored entries **after** this page's cleanup — the number the
    /// client turns into a page count.
    pub total: usize,
}

/// Business module over [`UserDocsService`] (where the directory lives),
/// [`DirectoryService`] (path rendering / listing), [`AclService`] and the
/// library store (the index itself).
pub struct FavoritesService {
    user_docs: Arc<UserDocsService>,
    dirs: Arc<dyn DirectoryService>,
    acl: Arc<AclService>,
    store: LibraryStore,
    locks: DocLocks,
    /// `user_id → favorites dir_id`, resolved once.
    ///
    /// Why it is a cache and not a lookup: the answer is on the hottest read
    /// path in the crate (`GET /docs/{id}` renders the heart), and resolving it
    /// from scratch costs `UserDocsService::resolve` (three tree listings plus a
    /// `path_of` walk) *and* another listing of the home. Platform nodes cannot
    /// be renamed, moved or deleted (403), so there is exactly one invalidation
    /// point — [`Self::ensure_dir`] creating it — and a stale hit is impossible
    /// while the process lives. A wiped `library.json` outside the API surfaces
    /// as a load error, not as a wrong directory.
    dir_ids: tokio::sync::RwLock<HashMap<String, DirId>>,
}

impl FavoritesService {
    pub fn new(
        user_docs: Arc<UserDocsService>,
        dirs: Arc<dyn DirectoryService>,
        acl: Arc<AclService>,
        store: LibraryStore,
    ) -> Self {
        Self {
            user_docs,
            dirs,
            acl,
            store,
            locks: DocLocks::new(),
            dir_ids: tokio::sync::RwLock::new(HashMap::new()),
        }
    }

    // ── The directory ──────────────────────────────────────────────────

    /// The caller's favorites `dir_id` — the cached fast path every read takes.
    ///
    /// `None` = no personal area (local single-user mode / no account), same
    /// answer as [`Self::ensure_dir`] but without provisioning anything.
    pub async fn dir_id(&self, actor: &ActorCtx) -> Result<Option<DirId>> {
        let Some(user) = actor.id.as_deref().filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if let Some(hit) = self.dir_ids.read().await.get(user) {
            return Ok(Some(hit.clone()));
        }
        let Some(home) = self.user_docs.resolve(actor).await?.home else {
            // No home ⇒ nobody owns an index. Not cached: it is the local-mode
            // answer, and `resolve` already short-circuits it before any I/O.
            return Ok(None);
        };
        let Some(found) = self.find_under(&home.dir_id).await? else {
            return Ok(None);
        };
        self.dir_ids
            .write()
            .await
            .insert(user.to_string(), found.dir_id.clone());
        Ok(Some(found.dir_id))
    }

    /// The caller's favorites directory, provisioning it on first use.
    ///
    /// `None` = the caller has no personal area (local single-user mode, or no
    /// account behind the request), in which case there is nobody to own a
    /// favorites index.
    pub async fn ensure_dir(&self, actor: &ActorCtx) -> Result<Option<DirMeta>> {
        let Some(home) = self.user_docs.resolve(actor).await?.home else {
            return Ok(None);
        };
        if let Some(found) = self.find_under(&home.dir_id).await? {
            return Ok(Some(self.remember(actor, found).await));
        }
        let created = match self
            .dirs
            .create(CreateDirectoryInput {
                parent_dir_id: home.dir_id.clone(),
                name: FAVORITES_DIR_NAME.to_string(),
                // Platform-owned, like the home: only admins may manage it.
                creator: None,
                icon: None,
                description: None,
            })
            .await
        {
            Ok(d) => d,
            // Lost a race with a concurrent first use — converge on the winner
            // instead of failing the caller (same rule as `ensure_home`).
            Err(DocError::NameConflict(_)) => match self.find_under(&home.dir_id).await? {
                Some(found) => return Ok(Some(self.remember(actor, found).await)),
                None => return Err(DocError::NameConflict(FAVORITES_DIR_NAME.into())),
            },
            Err(e) => return Err(e),
        };
        let stamped = self.stamp(&created, actor).await?;
        Ok(Some(self.remember(actor, stamped).await))
    }

    /// Record a resolved directory in the cache. Called only where the caller
    /// already paid for the lookup, so a hit costs nothing.
    async fn remember(&self, actor: &ActorCtx, dir: DirMeta) -> DirMeta {
        if let Some(user) = actor.id.as_deref().filter(|id| !id.is_empty()) {
            self.dir_ids
                .write()
                .await
                .insert(user.to_string(), dir.dir_id.clone());
        }
        dir
    }

    async fn find_under(&self, home_dir_id: &str) -> Result<Option<DirMeta>> {
        let tree = self.dirs.list_tree(home_dir_id).await?;
        Ok(tree
            .dirs
            .into_iter()
            .find(|d| !d.deleted && d.kind == LibraryKind::UserFavorites))
    }

    /// Marker + ACL for a freshly created favorites directory, in one place so
    /// a half-provisioned node cannot exist.
    async fn stamp(&self, dir: &DirMeta, actor: &ActorCtx) -> Result<DirMeta> {
        let mut meta = dir.clone();
        if meta.kind != LibraryKind::UserFavorites {
            meta = self
                .dirs
                .update_meta(
                    &meta.dir_id,
                    UpdateDirectoryMeta {
                        kind: Some(LibraryKind::UserFavorites),
                        ..Default::default()
                    },
                )
                .await?;
        }
        let wanted: Vec<Ace> = actor
            .id
            .iter()
            .map(|id| Ace {
                principal: id.clone(),
                role: AclRole::Edit,
            })
            .collect();
        if meta.acl.as_ref() != Some(&wanted) && !wanted.is_empty() {
            self.acl
                .write_system(AclTarget::Dir(&meta.dir_id), Some(wanted.clone()))
                .await?;
            meta.acl = Some(wanted);
        }
        Ok(meta)
    }

    // ── Reads ──────────────────────────────────────────────────────────

    /// Whether `doc_id` sits in the caller's index. Deliberately **not**
    /// gated: it answers a question about the caller's own list, and a document
    /// the caller may no longer view still counts as favorited (the listing
    /// just hides it).
    pub async fn is_favorited(&self, actor: &ActorCtx, doc_id: &str) -> Result<bool> {
        let Some(dir_id) = self.dir_id(actor).await? else {
            return Ok(false);
        };
        let idx = self.store.load(&dir_id).await?;
        Ok(idx.favorites.iter().any(|l| l.doc_id == doc_id))
    }

    /// The caller's whole favorites set, as ids — one index read, for a listing
    /// that needs to paint hearts on rows.
    ///
    /// Empty when the caller has no favorites directory yet (never used), which
    /// is the honest answer and costs no extra resolution: [`Self::dir_id`] is
    /// cached.
    pub async fn favorite_ids(&self, actor: &ActorCtx) -> Result<std::collections::HashSet<DocId>> {
        let Some(dir_id) = self.dir_id(actor).await? else {
            return Ok(std::collections::HashSet::new());
        };
        let idx = self.store.load(&dir_id).await?;
        Ok(idx.favorites.into_iter().map(|l| l.doc_id).collect())
    }

    /// One page of the favorites directory, resolved against the live tree.
    ///
    /// Seed of the cost contract: the window is fixed (`offset..offset+limit`),
    /// never "advance until a full page of visible entries" — page structure
    /// stays exact and the request cost stays bounded.
    pub async fn page(
        &self,
        actor: &ActorCtx,
        dir_id: &str,
        offset: usize,
        limit: Option<usize>,
    ) -> Result<FavoritesPage> {
        self.acl
            .check(actor, AclTarget::Dir(dir_id), AclRole::View)
            .await?;
        // The default and the ceiling are business policy, so they live here and
        // not in the HTTP query parser: the adapter forwards what it got.
        let limit = limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
        let idx = self.store.load(dir_id).await?;
        if idx.kind != LibraryKind::UserFavorites {
            return Err(DocError::BadRequest(format!(
                "{dir_id} is not a favorites directory"
            )));
        }
        let window: Vec<FavoriteLink> = idx
            .favorites
            .iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();

        // 1. Resolve through the directory pointers, memoized per directory.
        let mut dir_cache: HashMap<DirId, Option<LibraryIndex>> = HashMap::new();
        // Where each resolved document actually lives right now — page cleanup
        // writes these back over stale pointers.
        let mut truth: HashMap<DocId, DirId> = HashMap::new();
        let mut hits: Vec<(DirId, DocMeta)> = Vec::new();
        let mut stale: Vec<DocId> = Vec::new();
        let mut dead: Vec<DocId> = Vec::new();
        for link in &window {
            let Some(hint) = link.dir_id.clone() else {
                stale.push(link.doc_id.clone());
                continue;
            };
            if !dir_cache.contains_key(&hint) {
                let loaded = self.store.load(&hint).await.ok();
                dir_cache.insert(hint.clone(), loaded);
            }
            let Some(dir_idx) = dir_cache.get(&hint).and_then(|x| x.as_ref()) else {
                stale.push(link.doc_id.clone());
                continue;
            };
            match dir_idx.files.iter().find(|f| f.doc_id == link.doc_id) {
                // Still here. Deleted is *not* stale: it means the document is
                // gone, so no tree walk could find it.
                Some(entry) if entry.deleted => dead.push(link.doc_id.clone()),
                Some(entry) => {
                    truth.insert(link.doc_id.clone(), hint.clone());
                    hits.push((hint.clone(), entry.clone()))
                }
                None => stale.push(link.doc_id.clone()),
            }
        }

        // 2. One batched walk for whatever moved.
        if !stale.is_empty() {
            let found = self.store.locate_docs(&stale).await?;
            for doc_id in stale {
                match found.get(&doc_id) {
                    Some((dir_id, entry, _)) if !entry.deleted => {
                        truth.insert(doc_id.clone(), dir_id.clone());
                        hits.push((dir_id.clone(), entry.clone()))
                    }
                    _ => dead.push(doc_id),
                }
            }
        }

        // 3. Visibility, one effective ACL per **distinct** directory (never one
        //    `doc_effective` per document — that is a walk each).
        let mut visible: Vec<(DirId, DocMeta)> = Vec::with_capacity(hits.len());
        if actor.enforce() && !actor.is_admin {
            let mut by_dir: HashMap<DirId, Vec<DocMeta>> = HashMap::new();
            for (dir_id, meta) in hits {
                by_dir.entry(dir_id).or_default().push(meta);
            }
            for (dir_id, metas) in by_dir {
                let dir_eff = self.acl.dir_effective(&dir_id).await?;
                for meta in metas {
                    if file_visible(&meta, &dir_eff, actor) {
                        visible.push((dir_id.clone(), meta));
                    }
                }
            }
        } else {
            visible = hits;
        }

        // 4. Human paths (one ancestor walk per distinct directory, memoized).
        let mut renderer = DocPathRenderer::new(self.dirs.as_ref());
        let mut files = Vec::with_capacity(visible.len());
        for (dir_id, mut meta) in visible {
            meta.path = Some(
                renderer
                    .entry_path(&dir_id, &meta.file_name())
                    .await
                    .unwrap_or_else(|_| meta.name.clone()),
            );
            files.push(meta);
        }

        // 5. Clean up what this page proved: dead links go away, corrected
        //    pointers are written back so the next visit is a plain read. Only
        //    when there is something to fix — a clean page stays read-only.
        let pointer_moved = window.iter().any(|l| {
            truth
                .get(&l.doc_id)
                .is_some_and(|now| l.dir_id.as_ref() != Some(now))
        });
        let total = if dead.is_empty() && !pointer_moved {
            idx.favorites.len()
        } else {
            self.cleanup(dir_id, &dead, &truth).await?
        };

        // ponytail: `total` is the **stored** index length, not the exact number
        // of visible entries — exact would mean resolving all 500 favorites on
        // every request, i.e. the full sweep paging exists to avoid. Two
        // consequences the UI must tolerate: a page can come back shorter than
        // `limit` (dead or hidden links in the window), and the page count is an
        // upper bound. Upgrade path: persist a resolved visible count next to
        // the index and refresh it on the same write that changes the list.

        Ok(FavoritesPage { files, total })
    }

    // ── Write ──────────────────────────────────────────────────────────

    /// Add (`favorite = true`) or remove a favorite. Idempotent both ways.
    pub async fn set(&self, actor: &ActorCtx, doc_id: &str, favorite: bool) -> Result<bool> {
        // Existence + visibility first, and only for the **add** direction:
        // refusing must not leave a freshly provisioned (empty) favorites
        // directory behind, while removing has to keep working for a link whose
        // document is already gone (that is how a user cleans up).
        //
        // `locate_doc` doubles as the existence proof (its "not found" is the
        // honest answer for a bogus id) and as the directory pointer a page
        // needs, and the View gate reuses the same walk's index instead of
        // paying for one of its own.
        let parent_dir_id = if favorite {
            let (dir_id, parent_idx) = self.store.locate_doc(doc_id).await?;
            let entry = parent_idx
                .files
                .iter()
                .find(|f| f.doc_id == doc_id && !f.deleted)
                .ok_or_else(|| DocError::DocNotFound(doc_id.to_string()))?;
            if actor.enforce() && !actor.is_admin {
                let dir_eff = self.acl.dir_effective(&dir_id).await?;
                if !file_visible(entry, &dir_eff, actor) {
                    return Err(DocError::AclDenied {
                        actor: actor.id.clone().unwrap_or_else(|| "<anonymous>".into()),
                        required: AclRole::View.as_str(),
                    });
                }
            }
            Some(dir_id)
        } else {
            None
        };
        let Some(dir) = self.ensure_dir(actor).await? else {
            return Err(DocError::Forbidden(Some(
                "no personal documents area to hold favorites".into(),
            )));
        };
        self.acl
            .check(actor, AclTarget::Dir(&dir.dir_id), AclRole::Edit)
            .await?;

        let _guard = self.locks.acquire(&dir.dir_id).await;
        let mut idx = self.store.load(&dir.dir_id).await?;
        if !favorite {
            idx.favorites.retain(|l| l.doc_id != doc_id);
            self.store.save(&idx).await?;
            return Ok(false);
        }
        if idx.favorites.iter().any(|l| l.doc_id == doc_id) {
            return Ok(true);
        }
        let Some(parent_dir_id) = parent_dir_id else {
            return Err(DocError::DocNotFound(doc_id.to_string()));
        };

        // Ceiling: one prune sweep (dead links are cheap to drop, and reaching
        // 500 means the list is old), then refuse if it is still full.
        if idx.favorites.len() >= MAX_FAVORITES {
            self.prune_dead(&mut idx).await?;
            if idx.favorites.len() >= MAX_FAVORITES {
                return Err(DocError::BadRequest(format!(
                    "favorites are full ({MAX_FAVORITES}); remove some before adding more"
                )));
            }
        }
        idx.favorites.insert(
            0,
            FavoriteLink {
                doc_id: doc_id.to_string(),
                dir_id: Some(parent_dir_id),
                added_at: Utc::now(),
            },
        );
        self.store.save(&idx).await?;
        Ok(true)
    }

    // ── Index maintenance ──────────────────────────────────────────────

    /// Rewrite the index after a page proved something: `dead` links go away,
    /// and every resolved document's *actual* directory overwrites a stale
    /// pointer. Re-loads under the lock — a page is a read, and its cleanup must
    /// not clobber a concurrent toggle.
    async fn cleanup(
        &self,
        dir_id: &str,
        dead: &[DocId],
        truth: &HashMap<DocId, DirId>,
    ) -> Result<usize> {
        let _guard = self.locks.acquire(dir_id).await;
        let mut idx = self.store.load(dir_id).await?;
        idx.favorites.retain(|l| !dead.contains(&l.doc_id));
        for link in idx.favorites.iter_mut() {
            if let Some(now) = truth.get(&link.doc_id)
                && link.dir_id.as_ref() != Some(now)
            {
                link.dir_id = Some(now.clone());
            }
        }
        self.store.save(&idx).await?;
        // The count the client turns into pages: what is left after the cleanup.
        Ok(idx.favorites.len())
    }


    /// Drop links in `idx` that resolve to nothing. Returns `true` when the
    /// index changed (i.e. a retry at the ceiling is worth attempting).
    async fn prune_dead(&self, idx: &mut LibraryIndex) -> Result<bool> {
        let ids: Vec<DocId> = idx.favorites.iter().map(|l| l.doc_id.clone()).collect();
        let found = self.store.locate_docs(&ids).await?;
        let before = idx.favorites.len();
        idx.favorites.retain(|l| {
            found
                .get(&l.doc_id)
                .is_some_and(|(_, entry, _)| !entry.deleted)
        });
        Ok(idx.favorites.len() != before)
    }
}
